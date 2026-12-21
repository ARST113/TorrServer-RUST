package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

import java.util.Arrays;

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

    /** The examples of the server's own test (search_folds_case_accents_and_separators, api.rs). */
    static void testFoldsAsTheServerDoes() {
        eq("test movie 2024 1080p rus", Search.fold("Test.Movie_2024-1080p [RUS]"));
        eq("amelie le fabuleux destin d amelie poulain", Search.fold("  Amélie (Le Fabuleux Destin d'Amélie Poulain) "));
        eq("strasse oeuvre zizek lodz", Search.fold("Straße Œuvre ŽIŽEK Łódź"));
        eq("елки ecole", Search.fold("Ёлки ÉCOLE"));
        eq("cafe", Search.fold("Cafe\u0301"));
        eq("ijssel ijssel", Search.fold("ĲSSEL ĳssel"));
        eq("bucuresti bucuresti pho tieng viet ss", Search.fold("Bucureşti București Phở Tiếng Việt ẞ"));
        eq("ss ae oe th d o d h i ij k l l n n t s", Search.fold("ß æ œ þ ð ø đ ħ ı ĳ ĸ ŀ ł ŉ ŋ ŧ ſ"));
        eq("οδυσσεασ", Search.fold("ΟΔΥΣΣΕΑΣ"));
        eq("οδυσσεασ", Search.fold("οδυσσεας"));
        // Letters of their own in Cyrillic, not accents, also when written as two characters.
        eq("йога їжак", Search.fold("Йога Їжак"));
        eq("йога", Search.fold("И\u0306ога"));
        eq("東京 2020", Search.fold("【東京】 2020"));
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
