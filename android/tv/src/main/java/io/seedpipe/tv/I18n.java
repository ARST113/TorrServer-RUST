package io.seedpipe.tv;

import java.util.HashMap;
import java.util.Locale;
import java.util.Map;

/** English is the key and fallback. Only the selected locale loads its catalog. */
final class I18n {
    private I18n() {}

    enum Language {
        EN("en"), RU("ru"), UK("uk"), BE("be"), FR("fr"), ZH("zh-Hans");

        final String code;
        private Map<String, String> table;

        Language(String code) {
            this.code = code;
        }

        private static final Language[] ALL = values();

        static Language forLocale(Locale locale) {
            if ("zh".equals(locale.getLanguage())) {
                if (!locale.getScript().isEmpty()) return "Hans".equals(locale.getScript()) ? ZH : EN;
                return switch (locale.getCountry()) {
                    case "", "CN", "SG" -> ZH;
                    default -> EN;
                };
            }
            for (Language candidate : ALL) {
                if (candidate.code.equals(locale.getLanguage())) return candidate;
            }
            return EN;
        }

        String[] words() {
            return switch (this) {
                case EN -> new String[0];
                case RU -> I18nRu.WORDS;
                case UK -> I18nUk.WORDS;
                case BE -> I18nBe.WORDS;
                case FR -> I18nFr.WORDS;
                case ZH -> I18nZh.WORDS;
            };
        }

        private synchronized Map<String, String> translations() {
            if (table == null) {
                String[] words = words();
                var built = new HashMap<String, String>(words.length);
                for (int i = 0; i + 1 < words.length; i += 2) built.put(words[i], words[i + 1]);
                table = built;
            }
            return table;
        }

        int form(long n) {
            return switch (this) {
                case EN -> n == 1 ? 0 : 1;
                case RU, UK, BE -> slavicForm(n);
                case FR -> n >= -1 && n <= 1 ? 0 : 1;
                case ZH -> 0;
            };
        }
    }

    // Android updates the process default when the app language changes, even on a warm start.
    static Language language() {
        return Language.forLocale(Locale.getDefault());
    }

    static String t(String en) {
        Language language = language();
        return language == Language.EN ? en : language.translations().getOrDefault(en, en);
    }

    /** {@link #t} of each. */
    static String[] all(String... en) {
        String[] out = new String[en.length];
        for (int i = 0; i < en.length; i++) out[i] = t(en[i]);
        return out;
    }

    /** {@link String#format} of the translated pattern; a translation may reorder (%1$s) or drop arguments. */
    static String f(String en, Object... args) {
        return String.format(Locale.ROOT, t(en), args);
    }

    /** Translations of the singular key hold the forms in locale order, separated by pipes. */
    static String plural(long n, String one, String other) {
        Language language = language();
        if (language != Language.EN) {
            String translated = language.translations().get(one);
            if (translated != null) {
                String[] forms = translated.split("\\|");
                int index = language.form(n);
                if (index < forms.length) return String.format(Locale.ROOT, forms[index], n);
            }
        }
        return String.format(Locale.ROOT, Language.EN.form(n) == 0 ? one : other, n);
    }

    /** 0 for 1, 21, 101…; 1 for 2–4, 22–24…; 2 for the rest (0, 5–20, 25…). */
    private static int slavicForm(long n) {
        long abs = Math.abs(n), ten = abs % 10, hundred = abs % 100;
        if (ten == 1 && hundred != 11) return 0;
        if (ten >= 2 && ten <= 4 && (hundred < 12 || hundred > 14)) return 1;
        return 2;
    }

    /** The Accept-Language header for the app's requests, so the server answers in the same language. */
    static String acceptLanguage() {
        Language language = language();
        return language == Language.EN ? "en" : language.code + ", en;q=0.5";
    }
}
