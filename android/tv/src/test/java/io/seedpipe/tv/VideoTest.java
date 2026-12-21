package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

final class VideoTest {
    private VideoTest() {}

    /** A 1 GB, 1000 s file that stopped as described. */
    private static Video video(long resumeMs, boolean estimated, long durationMs, long resumeOffset, boolean finished,
            boolean inProgress, boolean watched) {
        return new Video(2, "Show.S01E03.mkv", "Show/Show.S01E03.mkv", "video/x-matroska", 1_000_000_000L,
                resumeMs, estimated, durationMs, resumeOffset, 0, finished, inProgress, watched, null);
    }

    static void testAReportedTimeResumesThere() {
        Video video = video(300_000, false, 1_000_000, 250_000_000, false, true, false);
        check(video.resumable(), "resumable");
        eq(300_000, video.startMs());
        eq("5:00", video.resumeClock());
        eq(250_000_000, video.resumeBytes());
        eq("Stopped at 5:00 of 16:40", video.progress());
    }

    /** VLC reports no time: the estimate starts 10 s early, and buffers from there. */
    static void testAnEstimateStartsEarlier() {
        Video video = video(300_000, true, 1_000_000, 300_000_000, false, true, false);
        eq(290_000, video.startMs());
        eq("~5:00", video.resumeClock());
        eq(290_000_000, video.resumeBytes());
        eq(0, video(5_000, true, 1_000_000, 5_000_000, false, true, false).startMs());
    }

    static void testWithoutAnOffsetTheTimeIsScaled() {
        eq(500_000_000, video(500_000, false, 1_000_000, -1, false, true, false).resumeBytes());
        eq(0, video(500_000, false, -1, -1, false, true, false).resumeBytes());
    }

    /** What the listing says after a player reported where it stopped. */
    static void testEndedAfterAReportedStop() {
        // In the last 2% or minute: watched, and the server cleared the mark (no resume_at).
        check(at(0, false, true).ended(), "watched, no mark");
        // A little earlier the mark stays, as finished.
        check(at(100, true, true).ended(), "finished mark");
        // Stopped part-way, the first time and in a rewatch.
        check(!at(100, false, false).ended(), "part-way");
        check(!at(100, false, true).ended(), "part-way in a rewatch");
    }

    private static Video at(long resumeAt, boolean finished, boolean watched) {
        return new Video(0, "Film.mkv", "Film.mkv", "video/x-matroska", 1_000_000_000L, resumeAt > 0 ? 300_000 : -1,
                false, 1_000_000, -1, resumeAt, finished, !finished, watched, null);
    }

    static void testWatchedAndPartlyWatched() {
        Video finished = video(990_000, false, 1_000_000, 990_000_000, true, false, true);
        check(!finished.resumable(), "finished is not resumable");
        eq("Watched", finished.progress());
        eq("Stopped at 5:00 of 16:40  ·  Watched", video(300_000, false, 1_000_000, 1, false, true, true).progress());
        eq("Watched to about 40%", video(-1, false, -1, 400_000_000, false, true, false).progress());
        eq(null, video(-1, false, -1, 5_000_000, false, true, false).progress());
        eq(null, video(-1, false, -1, 400_000_000, false, false, false).progress());
    }
}
