package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.eq;

import java.util.TimeZone;

final class ExitReasonsTest {
    private ExitReasonsTest() {}

    private static final TimeZone UTC = TimeZone.getTimeZone("UTC");

    static void testLineSaysWhenWhyAndHowMuchMemory() {
        eq("2026-12-16 21:14 · Android ran low on memory · 212 MB · service running",
                ExitReasons.line(1797455640000L, UTC, ExitReasons.LOW_MEMORY, 0, 212 * 1024 + 5, 125, null));
        eq("2026-12-16 21:14 · Engine crash · on screen\n  SIGSEGV in libseedpipe.so",
                ExitReasons.line(1797455640000L, UTC, 5, 11, 0, 100, " SIGSEGV in libseedpipe.so "));
    }

    static void testSigkillReadsAsTheSystemsKill() {
        eq("Killed by the system (often low memory)", ExitReasons.name(ExitReasons.SIGNALED, 9));
        eq("Killed by signal 6", ExitReasons.name(ExitReasons.SIGNALED, 6));
    }

    static void testTheTvsCleanerIsNamedNotLowMemory() {
        eq("2026-12-16 21:14 · Closed by the TV's cleaner (TCL) · service running\n  tguard-kill",
                ExitReasons.line(1797455640000L, UTC, ExitReasons.SIGNALED, 9, 0, 125, "tguard-kill"));
        eq(true, ExitReasons.firmwareKill("TGuard-kill-lowSwapFree"));
        eq(false, ExitReasons.firmwareKill(null));
        eq(false, ExitReasons.firmwareKill("kill background"));
    }

    static void testUnknownReasonKeepsItsCode() {
        eq("Reason 42", ExitReasons.name(42, 0));
    }

    static void testRankFollowsAndroidsImportance() {
        eq("on screen", ExitReasons.rank(100));
        eq("service running", ExitReasons.rank(125));
        eq("in the background", ExitReasons.rank(300));
        eq("cached", ExitReasons.rank(400));
    }

    static void testRussian() {
        java.util.Locale.setDefault(java.util.Locale.forLanguageTag("ru"));
        try {
            eq("Android не хватило памяти", ExitReasons.name(ExitReasons.LOW_MEMORY, 0));
        } finally {
            java.util.Locale.setDefault(java.util.Locale.ENGLISH);
        }
    }
}
