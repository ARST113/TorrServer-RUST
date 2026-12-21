package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

final class StartFileTest {
    private StartFileTest() {}

    /** Where a torrent starts: the cases the server's rule passes too (crates/httpd/src/start_file.rs). */
    static void testStartFileCasesSharedWithTheServer() throws IOException {
        int cases = 0;
        String name = "";
        List<Video> files = new ArrayList<>();
        for (String line : Files.readAllLines(Path.of(System.getProperty("start_file_cases")))) {
            if (line.isEmpty() || line.startsWith("#")) continue;
            int space = line.indexOf(' ');
            String word = line.substring(0, space);
            String rest = line.substring(space + 1);
            switch (word) {
                case "case" -> {
                    name = rest;
                    files.clear();
                }
                case "next", "first" -> {
                    files.sort((a, b) -> Episodes.compare(a.path, b.path));
                    int next = StartFile.nextUp(files);
                    int at = next >= 0 ? next : StartFile.first(files);
                    eq(name + ": " + line, name + ": " + (next >= 0 ? "next " : "first ") + files.get(at).path);
                    cases++;
                }
                default -> {
                    boolean watched = rest.startsWith("*");
                    String path = watched ? rest.substring(1) : rest;
                    String type = path.endsWith(".dts") ? "audio/vnd.dts"
                            : MediaTypes.byExtension(MediaTypes.extension(path), true);
                    files.add(new Video(files.size(), path, path, type != null ? type : "video/mp4",
                            Long.parseLong(word) * 1_000_000, -1, false, -1, -1, 0, false, false, watched, null));
                }
            }
        }
        check(cases > 20, cases + " cases read");
        eq(-1, StartFile.nextUp(List.of()));
        eq(-1, StartFile.first(List.of()));
    }

    /** A mark at the end counts as watched, like the watched flag. */
    static void testAFinishedMarkCountsAsWatched() {
        Video finished = new Video(0, "E01.mkv", "E01.mkv", "video/x-matroska", 1_000, 990_000, false, 1_000_000, -1, 10,
                true, false, false, null);
        Video fresh = new Video(1, "E02.mkv", "E02.mkv", "video/x-matroska", 1_000, -1, false, -1, -1, 0, false, true,
                false, null);
        eq(1, StartFile.nextUp(List.of(finished, fresh)));
        eq(-1, StartFile.nextUp(List.of(fresh, finished)));
    }
}
