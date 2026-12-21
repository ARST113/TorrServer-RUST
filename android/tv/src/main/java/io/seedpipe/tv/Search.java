package io.seedpipe.tv;

import java.text.Normalizer;

/**
 * Library search as the web console and the API do it ({@code fold} in console.js and api.rs):
 * case, accents and separators do not count, and every word of the query must occur, so
 * "the matrix" finds {@code The.Matrix.1999}. Plain Java, so the JVM tests cover it.
 */
final class Search {
    private Search() {}

    /**
     * {@code text} in lower case, accents dropped ("é" is "e", "ł" is "l") and every run of other
     * characters (dots, dashes, underscores, brackets, spaces) one space. In Cyrillic only "ё"
     * becomes "е": "й" is a letter of its own, with its own place in the alphabet.
     */
    static String fold(String text) {
        String whole = Normalizer.normalize(text, Normalizer.Form.NFC);
        var out = new StringBuilder(whole.length());
        boolean gap = false;
        for (int i = 0; i < whole.length(); ) {
            int c = whole.codePointAt(i);
            int start = i;
            i += Character.charCount(c);
            if (mark(c)) continue; // An accent of the letter before.
            if (!letterOrNumber(c)) {
                gap = true;
                continue;
            }
            if (gap && out.length() > 0) out.append(' ');
            gap = false;
            if (c < 0x80 || Character.UnicodeScript.of(c) == Character.UnicodeScript.CYRILLIC) {
                int lower = Character.toLowerCase(c);
                out.appendCodePoint(lower == 'ё' ? 'е' : lower);
                continue;
            }
            // The letter without its accents (some split into several, as Korean syllables do).
            String parts = Normalizer.normalize(whole.substring(start, i), Normalizer.Form.NFD);
            for (int j = 0; j < parts.length(); ) {
                int part = parts.codePointAt(j);
                j += Character.charCount(part);
                if (mark(part)) continue;
                int lower = Character.toLowerCase(part);
                String letters = kept(lower);
                if (letters == null) out.appendCodePoint(lower);
                else out.append(letters);
            }
        }
        return out.toString();
    }

    private static boolean mark(int c) {
        return switch (Character.getType(c)) {
            case Character.NON_SPACING_MARK, Character.COMBINING_SPACING_MARK, Character.ENCLOSING_MARK -> true;
            default -> false;
        };
    }

    private static boolean letterOrNumber(int c) {
        return Character.isLetterOrDigit(c) || Character.getType(c) == Character.LETTER_NUMBER
                || Character.getType(c) == Character.OTHER_NUMBER;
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
