package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.eq;

final class BufferChoiceTest {
    private BufferChoiceTest() {}

    static void testAutoIsTheDefaultAndStoredSecondsKeepTheirMeaning() {
        eq(BufferChoice.AUTO, BufferChoice.fromStored(null));
        eq(BufferChoice.AUTO, BufferChoice.fromStored(-1));
        eq(10, BufferChoice.fromStored(10));
        eq(0, BufferChoice.fromStored(0));
        eq(60, BufferChoice.fromStored(600));
        eq(0, BufferChoice.fromStored(-7));
    }

    static void testChoicesListAutoThenOffThenSeconds() {
        int[] expected = {-1, 0, 5, 10, 15, 20, 30, 45, 60};
        eq(expected.length, BufferChoice.CHOICES.length);
        for (int i = 0; i < expected.length; i++) eq(expected[i], BufferChoice.CHOICES[i]);
        eq("Auto (default)", BufferChoice.choiceLabel(BufferChoice.AUTO));
        eq("Off · start at once", BufferChoice.choiceLabel(0));
        eq("10 s", BufferChoice.choiceLabel(10));
        eq("Auto", BufferChoice.label(BufferChoice.AUTO));
        eq("Off", BufferChoice.label(0));
        eq("15 s", BufferChoice.label(15));
    }

    static void testPrepareFallsBackToAutoWhenOff() {
        eq(BufferChoice.AUTO, BufferChoice.forPrepare(0));
        eq(BufferChoice.AUTO, BufferChoice.forPrepare(BufferChoice.AUTO));
        eq(20, BufferChoice.forPrepare(20));
    }

    static void testRequestSendsAutoOrTheNumber() {
        eq("auto", BufferChoice.requestValue(BufferChoice.AUTO));
        eq(30, BufferChoice.requestValue(30));
    }

    static void testAutoStatus() {
        eq("", BufferChoice.autoStatus(false, 10));
        eq("Auto: measuring", BufferChoice.autoStatus(true, -1));
        eq("Auto: 12 s", BufferChoice.autoStatus(true, 12.4));
        eq("Auto: 3 s", BufferChoice.autoStatus(true, 3));
        java.util.Locale.setDefault(java.util.Locale.forLanguageTag("ru"));
        try {
            eq("Авто: 12 с", BufferChoice.autoStatus(true, 12));
            eq("Авто: измерение", BufferChoice.autoStatus(true, -1));
            eq("Авто (по умолчанию)", BufferChoice.choiceLabel(BufferChoice.AUTO));
        } finally {
            java.util.Locale.setDefault(java.util.Locale.ENGLISH);
        }
    }
}
