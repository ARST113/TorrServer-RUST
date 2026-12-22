package io.seedpipe.tv;

import java.text.Normalizer;

/**
 * Library search as the web console and the API do it ({@code fold} in console.js and api.rs, the
 * cases in crates/httpd/testdata/search_fold.txt): case, accents and separators do not count, and
 * every word of the query must occur, so "the matrix" finds {@code The.Matrix.1999}. Plain Java, so
 * the JVM tests cover it.
 */
final class Search {
    private Search() {}

    /**
     * {@code text} in lower case, accents of Latin and Greek letters dropped ("é" is "e", "ł" is "l",
     * "ά" is "α"), "ς" as "σ", and every run of other characters (dots, dashes, underscores, brackets,
     * spaces) one space. In Cyrillic only "ё" becomes "е": "й", "ї" and "ў" are letters of their own,
     * also typed as a letter and a combining mark.
     */
    static String fold(String text) {
        var out = new StringBuilder(text.length());
        boolean gap = false;
        for (int i = 0; i < text.length(); ) {
            int c = text.codePointAt(i);
            i += Character.charCount(c);
            if (mark(c)) { // An accent of the letter before.
                int last = out.length() - 1;
                char joined = gap || last < 0 ? 0 : joined(out.charAt(last), c);
                if (joined != 0) out.setCharAt(last, joined);
                continue;
            }
            if (!letterOrNumber(c)) {
                gap = true;
                continue;
            }
            if (gap && out.length() > 0) out.append(' ');
            gap = false;
            String letters = Character.toString(c);
            if (accented(c)) letters = Normalizer.normalize(letters, Normalizer.Form.NFD);
            for (int j = 0; j < letters.length(); ) {
                int part = letters.codePointAt(j);
                j += Character.charCount(part);
                if (mark(part)) continue;
                int lower = Character.toLowerCase(part);
                String kept = kept(lower);
                if (kept != null) out.append(kept);
                else out.appendCodePoint(lower == 'ё' ? 'е' : lower);
            }
        }
        return out.toString();
    }

    /** A combining accent (U+0300 to U+036F). */
    private static boolean mark(int c) {
        return c >= 0x300 && c <= 0x36f;
    }

    /** The Latin and Greek letters whose accents NFD splits off. */
    private static boolean accented(int c) {
        return (c >= 0xc0 && c <= 0x24f) || (c >= 0x386 && c <= 0x3ce) || (c >= 0x1e00 && c <= 0x1eff);
    }

    /** The letter a Cyrillic letter and a combining mark make, or 0. */
    private static char joined(char letter, int mark) {
        if (mark == 0x306 && letter == 'и') return 'й';
        if (mark == 0x306 && letter == 'у') return 'ў';
        if (mark == 0x308 && letter == 'і') return 'ї';
        return 0;
    }

    /** Alphabetic or a number, as Rust's {@code char::is_alphanumeric}. */
    private static boolean letterOrNumber(int c) {
        return switch (Character.getType(c)) {
            case Character.DECIMAL_DIGIT_NUMBER, Character.LETTER_NUMBER, Character.OTHER_NUMBER -> true;
            default -> Character.isAlphabetic(c);
        };
    }

    /** The letters Unicode does not decompose (console.js has the same table), or null. */
    private static String kept(int letter) {
        return switch (letter) {
            case 'ß' -> "ss";
            case 'æ' -> "ae";
            case 'œ' -> "oe";
            case 'þ' -> "th";
            case 'ð', 'đ' -> "d";
            case 'ø' -> "o";
            case 'ħ' -> "h";
            case 'ı' -> "i";
            case 'ĳ' -> "ij";
            case 'ĸ' -> "k";
            case 'ŀ', 'ł' -> "l";
            case 'ŉ', 'ŋ' -> "n";
            case 'ŧ' -> "t";
            case 'ſ' -> "s";
            case 'ς' -> "σ";
            default -> null;
        };
    }

    /** Whether every word of the {@link #fold}ed {@code query} occurs in the {@link #fold}ed {@code text}. */
    static boolean matches(String text, String query) {
        for (String word : query.split(" ")) if (!text.contains(word)) return false;
        return true;
    }
}
