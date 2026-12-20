package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.util.Arrays;

final class PosterHostsTest {
    private static final String TMDB = "https://image.tmdb.org/t/p/w500/a.jpg";
    private static final String MIRROR = "https://imagetmdb.com/t/p/w500/a.jpg";
    private static final long NOW = 1_800_000_000_000L;

    private PosterHostsTest() {}

    private static File mark() throws IOException {
        File dir = Files.createTempDirectory("hosts").toFile();
        dir.deleteOnExit();
        return new File(dir, "tmdb-blocked");
    }

    private static void order(PosterHosts hosts, String source, long now, String... expected) {
        eq(Arrays.asList(expected), Arrays.asList(hosts.order(source, now)));
    }

    static void testOnlyTmdbHasAMirror() throws IOException {
        PosterHosts hosts = new PosterHosts(mark());
        order(hosts, "https://example.com/t/p/w500/a.jpg", NOW, "https://example.com/t/p/w500/a.jpg");
        order(hosts, MIRROR, NOW, MIRROR);
        order(hosts, TMDB, NOW, TMDB, MIRROR);
        eq(TMDB, hosts.shown("http://image.tmdb.org/t/p/w500/a.jpg"));
        eq(null, hosts.shown("ftp://example.com/a.jpg"));
        eq(null, hosts.shown(null));
    }

    static void testBlockedTmdbPutsTheMirrorFirstForAWhile() throws IOException {
        File mark = mark();
        PosterHosts hosts = new PosterHosts(mark);
        hosts.loaded(TMDB, MIRROR, 1, NOW);
        order(hosts, TMDB, NOW + 1000, MIRROR, TMDB);
        eq(MIRROR, hosts.shown(TMDB));
        // A restart knows it too.
        hosts = new PosterHosts(mark);
        order(hosts, TMDB, NOW + 1000, MIRROR, TMDB);
        // The mirror answering first says nothing new about TMDB, which is asked again in time.
        hosts.loaded(TMDB, MIRROR, 0, NOW + 1000);
        order(hosts, TMDB, NOW + PosterHosts.RETRY_MS, TMDB, MIRROR);
        eq(MIRROR, hosts.shown(TMDB));
        hosts.loaded(TMDB, TMDB, 0, NOW + PosterHosts.RETRY_MS);
        order(hosts, TMDB, NOW + PosterHosts.RETRY_MS, TMDB, MIRROR);
        eq(TMDB, hosts.shown(TMDB));
        check(!mark.exists(), "unmarked");
    }

    static void testOtherHostsSayNothingAboutTmdb() throws IOException {
        File mark = mark();
        PosterHosts hosts = new PosterHosts(mark);
        hosts.loaded("https://example.com/a.jpg", "https://example.com/a.jpg", 0, NOW);
        eq(TMDB, hosts.shown(TMDB));
        check(!mark.exists(), "no mark");
    }
}
