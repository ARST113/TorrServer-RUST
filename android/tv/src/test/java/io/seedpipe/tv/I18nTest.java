package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.IllegalFormatException;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

final class I18nTest {
    private I18nTest() {}

    private static final Pattern SPEC = Pattern.compile("%(\\d+\\$)?[-#+ 0,(]*\\d*(\\.\\d+)?([a-zA-Z%])");

    private static void inLanguage(I18n.Language language, Runnable body) {
        java.util.Locale previous = java.util.Locale.getDefault();
        java.util.Locale.setDefault(java.util.Locale.forLanguageTag(language.code));
        try {
            body.run();
        } finally {
            java.util.Locale.setDefault(previous);
        }
    }

    static void testWarmLanguageChange() {
        inLanguage(I18n.Language.UK, () -> {
            eq("Головна", I18n.all("Home")[0]);
            eq("uk, en;q=0.5", I18n.acceptLanguage());
            java.util.Locale.setDefault(java.util.Locale.CANADA_FRENCH);
            eq("Accueil", I18n.all("Home")[0]);
            eq("0 torrent", I18n.plural(0, "%d torrent", "%d torrents"));
            eq("fr, en;q=0.5", I18n.acceptLanguage());
        });
        eq("Home", I18n.t("Home"));
    }

    static void testEnglishIsTheKey() {
        eq("Cancel", I18n.t("Cancel"));
        eq("Stopped at 1:00 of 2:00", I18n.f("Stopped at %s of %s", "1:00", "2:00"));
        eq("1 torrent", I18n.plural(1, "%d torrent", "%d torrents"));
        eq("0 torrents", I18n.plural(0, "%d torrent", "%d torrents"));
        eq("en", I18n.acceptLanguage());
    }

    static void testRussianWordsAndForms() {
        inLanguage(I18n.Language.RU, () -> {
            eq("Отмена", I18n.t("Cancel"));
            eq("Not in the table", I18n.t("Not in the table"));
            eq("Остановлено на 1:00 из 2:00", I18n.f("Stopped at %s of %s", "1:00", "2:00"));
            eq("1 торрент", I18n.plural(1, "%d torrent", "%d torrents"));
            eq("3 торрента", I18n.plural(3, "%d torrent", "%d torrents"));
            eq("11 торрентов", I18n.plural(11, "%d torrent", "%d torrents"));
            eq("21 торрент", I18n.plural(21, "%d torrent", "%d torrents"));
            eq("Остановлено на 5:00 из 16:40", new Video(2, "a.mkv", "a.mkv", "video/x-matroska", 1_000_000_000L,
                    300_000, false, 1_000_000, 250_000_000, 0, false, true, false, null).progress());
            eq("файл 4", Episodes.shortLabel("Concert.mkv", 4));
            check(I18n.acceptLanguage().startsWith("ru"), "Accept-Language asks for Russian");
        });
    }

    static void testUkrainianWordsAndForms() {
        inLanguage(I18n.Language.forLocale(java.util.Locale.forLanguageTag("uk-UA")), () -> {
            eq("uk, en;q=0.5", I18n.acceptLanguage());
            eq("Налаштування", I18n.t("Settings"));
            eq("Зупинено на 1:00 із 2:00", I18n.f("Stopped at %s of %s", "1:00", "2:00"));
            eq("21 торент", I18n.plural(21, "%d torrent", "%d torrents"));
            eq("22 торенти", I18n.plural(22, "%d torrent", "%d torrents"));
            eq("12 торентів", I18n.plural(12, "%d torrent", "%d torrents"));
        });
    }

    static void testBelarusianWordsAndForms() {
        inLanguage(I18n.Language.forLocale(java.util.Locale.forLanguageTag("be-BY")), () -> {
            eq("be, en;q=0.5", I18n.acceptLanguage());
            eq("Налады", I18n.t("Settings"));
            eq("Спынена на 1:00 з 2:00", I18n.f("Stopped at %s of %s", "1:00", "2:00"));
            eq("21 торэнт", I18n.plural(21, "%d torrent", "%d torrents"));
            eq("22 торэнты", I18n.plural(22, "%d torrent", "%d torrents"));
            eq("12 торэнтаў", I18n.plural(12, "%d torrent", "%d torrents"));
        });
    }

    static void testFrenchWordsAndForms() {
        inLanguage(I18n.Language.forLocale(java.util.Locale.forLanguageTag("fr-CA")), () -> {
            eq("fr, en;q=0.5", I18n.acceptLanguage());
            eq("Paramètres", I18n.t("Settings"));
            eq("0 torrent", I18n.plural(0, "%d torrent", "%d torrents"));
            eq("1 torrent", I18n.plural(1, "%d torrent", "%d torrents"));
            eq("2 torrents", I18n.plural(2, "%d torrent", "%d torrents"));
            eq("21 pairs", I18n.plural(21, "%d peer", "%d peers"));
        });
    }

    static void testSimplifiedChineseWordsAndForms() {
        for (String tag : List.of("zh", "zh-CN", "zh-SG", "zh-Hans", "zh-Hans-CN")) {
            eq(I18n.Language.ZH, I18n.Language.forLocale(java.util.Locale.forLanguageTag(tag)));
        }
        for (String tag : List.of("zh-Hant", "zh-Hant-CN", "zh-TW", "zh-HK", "zh-MO")) {
            eq(I18n.Language.EN, I18n.Language.forLocale(java.util.Locale.forLanguageTag(tag)));
        }
        inLanguage(I18n.Language.ZH, () -> {
            eq("zh-Hans, en;q=0.5", I18n.acceptLanguage());
            eq("设置", I18n.t("Settings"));
            for (int n : new int[] {0, 1, 2, 21}) {
                eq(n + " 个种子", I18n.plural(n, "%d torrent", "%d torrents"));
            }
        });
    }

    /** Android provides Cyrillic sizes ("146 кБ"), so no Latin "/s" or "s" may follow them. */
    static void testCyrillicUnits() {
        eq("146 kB/s", I18n.f("%s/s", "146 kB"));
        inLanguage(I18n.Language.RU, () -> {
            eq("146 кБ/с", I18n.f("%s/s", "146 кБ"));
            eq("166 с · 24 МБ", I18n.f("%.0f s · %s", 166.0, "24 МБ"));
            eq("осталось около 5 с", I18n.f("about %d s left", 5));
        });
        Pattern latin = Pattern.compile("/s\\b|(%d|%\\.0f|%s) s\\b");
        for (var language : List.of(I18n.Language.RU, I18n.Language.UK, I18n.Language.BE)) {
            String[] words = language.words();
            for (int i = 1; i < words.length; i += 2) {
                check(!latin.matcher(words[i]).find(), "Latin seconds in: " + words[i]);
            }
        }
    }

    static void testSlavicPluralRule() {
        int[] one = {1, 21, 101, 1001};
        int[] few = {2, 3, 4, 22, 34, 102};
        int[] many = {0, 5, 11, 12, 14, 19, 20, 25, 111, 112};
        for (var language : List.of(I18n.Language.RU, I18n.Language.UK, I18n.Language.BE)) {
            for (int n : one) eq(0, language.form(n));
            for (int n : few) eq(1, language.form(n));
            for (int n : many) eq(2, language.form(n));
        }
    }

    /** Pairs, unique and trimmed keys, and every translation formats with its English arguments. */
    static void testTableIsWellFormed() {
        var reference = keys(I18n.Language.RU);
        for (I18n.Language language : I18n.Language.values()) {
            eq(language, I18n.Language.forLocale(java.util.Locale.forLanguageTag(language.code)));
            if (language == I18n.Language.EN) continue;
            if (language == I18n.Language.ZH) {
                eq(reference.keySet(), keys(language).keySet());
            } else if (language != I18n.Language.RU) {
                eq(reference, keys(language));
            }
            inLanguage(language, () -> {
                eq(language.code + ", en;q=0.5", I18n.acceptLanguage());
                String[] words = language.words();
                for (int i = 0; i < words.length; i += 2) eq(words[i + 1], I18n.t(words[i]));
            });
        }
    }

    static void testLanguageSelectionAndFallback() {
        eq(I18n.Language.RU, I18n.Language.forLocale(java.util.Locale.forLanguageTag("ru-RU")));
        eq(I18n.Language.EN, I18n.Language.forLocale(java.util.Locale.forLanguageTag("zz")));
        inLanguage(I18n.Language.RU, () -> eq("3 cats", I18n.plural(3, "%d cat", "%d cats")));
    }

    /** Match both the keys and which ones need plural forms across all catalogs. */
    private static HashMap<String, Boolean> keys(I18n.Language language) {
        String[] table = language.words();
        eq(0, table.length % 2);
        var keys = new HashMap<String, Boolean>();
        for (int i = 0; i < table.length; i += 2) {
            String en = table[i], translated = table[i + 1];
            check(keys.put(en, translated.contains("|")) == null, "duplicate key: " + en);
            check(en.equals(en.trim()) && !en.isEmpty(), "untrimmed key: " + en);
            check(!translated.isEmpty() && translated.equals(translated.trim()), "untrimmed translation of " + en);
            Object[] args = arguments(en);
            String[] forms = translated.split("\\|", -1);
            int count = switch (language) {
                case EN, FR -> 2;
                case ZH -> 1;
                case RU, UK, BE -> 3;
            };
            check(forms.length == 1 || forms.length == count, "wrong form count: " + en);
            if (forms.length > 1) check(en.contains("%d"), "plural without a count: " + en);
            // Text without specifiers goes through t() alone and may hold a plain "100%".
            boolean pattern = SPEC.matcher(en).find();
            for (String form : forms) {
                if (!pattern) continue;
                try {
                    String.format(java.util.Locale.ROOT, form, args);
                } catch (IllegalFormatException error) {
                    throw new AssertionError("translation of \"" + en + "\" does not format: " + error);
                }
                // A count shown in English is present in the translation too.
                if (en.contains("%d") || en.contains("%s")) check(form.contains("%"), "translation drops the values: " + en);
            }
        }
        return keys;
    }

    /** Sample arguments for the specifiers in {@code pattern}, in argument order. */
    private static Object[] arguments(String pattern) {
        List<Object> args = new ArrayList<>();
        Matcher match = SPEC.matcher(pattern);
        int next = 0;
        while (match.find()) {
            char conversion = match.group(3).charAt(0);
            if (conversion == '%' || conversion == 'n') continue;
            int index = match.group(1) == null ? next++ : Integer.parseInt(match.group(1).replace("$", "")) - 1;
            Object value = conversion == 'd' ? (Object) 7 : conversion == 'f' ? (Object) 1.5 : "x";
            while (args.size() <= index) args.add(null);
            args.set(index, value);
        }
        return args.toArray();
    }
}
