package io.seedpipe.tv;

import java.io.File;
import java.io.IOException;

/**
 * Where a poster can be fetched from. TMDB's image host is blocked in some countries, so its
 * posters have a second address, a mirror of the same files. TMDB is asked first; once it fails
 * where the mirror answers, the mirror goes first (a blocked host often hangs until the timeout)
 * and TMDB is tried first again every {@link #RETRY_MS}. That TMDB is blocked is kept as an empty
 * file, so a restart knows it too. Thread-safe. Plain Java, so the JVM tests cover it.
 */
final class PosterHosts {
    static final long RETRY_MS = 60 * 60_000;
    private static final String TMDB = "https://image.tmdb.org/t/p/";
    private static final String MIRROR = "https://imagetmdb.com/t/p/";
    /** Exists while TMDB is blocked; modified when that was last seen. */
    private final File mark;
    private boolean blocked;
    private long seenAt;

    PosterHosts(File mark) {
        this.mark = mark;
        seenAt = mark.lastModified();
        blocked = seenAt > 0;
    }

    /** The https address to fetch for a poster URL, or null for one that cannot load. */
    static String https(String url) {
        if (url == null) return null;
        if (url.startsWith("https://")) return url;
        if (url.startsWith("http://")) return "https://" + url.substring("http://".length());
        return null;
    }

    /** The addresses to try for {@code source} (an https URL) at {@code now}, in order. */
    synchronized String[] order(String source, long now) {
        String mirror = mirror(source);
        if (mirror == null) return new String[] {source};
        boolean mirrorFirst = blocked && now >= seenAt && now - seenAt < RETRY_MS;
        return mirrorFirst ? new String[] {mirror, source} : new String[] {source, mirror};
    }

    /** Notes that {@code source} loaded from {@code address}, the {@code tried}th asked (from 0). */
    synchronized void loaded(String source, String address, int tried, long now) {
        if (mirror(source) == null) return;
        if (address.equals(source)) {
            if (blocked) mark.delete();
            blocked = false;
        } else if (tried > 0) {
            // TMDB was asked first and failed, so the mirror leads for another while.
            blocked = true;
            seenAt = now;
            try {
                mark.createNewFile();
                mark.setLastModified(now);
            } catch (IOException error) {
                // Best effort: only a restart forgets it.
            }
        }
    }

    /** The address another app (the launcher) should load {@code url} from, or null. */
    synchronized String shown(String url) {
        String source = https(url);
        String mirror = blocked && source != null ? mirror(source) : null;
        return mirror != null ? mirror : source;
    }

    private static String mirror(String source) {
        return source.startsWith(TMDB) ? MIRROR + source.substring(TMDB.length()) : null;
    }
}
