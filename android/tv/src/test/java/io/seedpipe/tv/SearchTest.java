package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.regex.Pattern;

final class SearchTest {
    private SearchTest() {}

    private static boolean finds(String query, String name) {
        return Search.matches(Search.fold(name), Search.fold(query));
    }

    static void testFindsDottedNamesByTheirWords() {
        check(finds("the matrix", "The.Matrix.1999.1080p.BluRay"), "dots");
        check(finds("Matrix the", "The_Matrix-1999"), "any order");
        check(finds("matr", "The.Matrix.1999"), "part of a word");
        check(finds("the.matrix", "The Matrix"), "dots in the query");
        check(finds("Spider-Man", "Spider Man 2002"), "a dash");
        check(finds("", "The.Matrix.1999"), "no words");
        check(finds(" - ", "The.Matrix.1999"), "only separators");
        check(!finds("the matrix reloaded", "The.Matrix.1999"), "every word must match");
        check(finds("елки", "Ёлки.2010"), "ё");
        check(finds("AB12CD", "Film ab12cd34"), "an info hash");
    }

    /** The cases the server's fold and the web console's pass too (crates/httpd/testdata/search_fold.txt). */
    static void testFoldCasesSharedWithTheServer() throws IOException {
        int cases = 0;
        for (String line : Files.readAllLines(Path.of(System.getProperty("search_fold_cases")))) {
            int tab = line.indexOf('\t');
            if (tab < 0) continue;
            eq(line + " -> " + unescape(line.substring(tab + 1)), line + " -> " + Search.fold(unescape(line.substring(0, tab))));
            cases++;
        }
        check(cases >= 20, cases + " cases");
    }

    /** Each backslash, "u" and four hex digits as that character. */
    private static String unescape(String text) {
        return Pattern.compile("\\\\u([0-9a-fA-F]{4})").matcher(text)
                .replaceAll(m -> Character.toString(Integer.parseInt(m.group(1), 16)));
    }

    /** The library's order: natural, by the folded title, as the console's "Name". */
    static void testTitlesSortByNumberAndWithoutAccents() {
        String[] titles = {"Show 10", "Zoo", "Show.2", "Élite", "Fargo", "show 1", "Dune"};
        Arrays.sort(titles, (a, b) -> Episodes.natural(Search.fold(a), Search.fold(b)));
        eq("[Dune, Élite, Fargo, show 1, Show.2, Show 10, Zoo]", Arrays.toString(titles));
        String[] russian = {"Каста", "Йога", "Ищу", "Ёлки", "Ирония судьбы", "Дом", "Жара"};
        Arrays.sort(russian, (a, b) -> Episodes.natural(Search.fold(a), Search.fold(b)));
        eq("[Дом, Ёлки, Жара, Ирония судьбы, Ищу, Йога, Каста]", Arrays.toString(russian));
    }
}
