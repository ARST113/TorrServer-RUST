package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.eq;

import java.util.Arrays;

final class WrapTest {
    private WrapTest() {}

    private static void lines(String expected, int room, int... widths) {
        eq(expected, Arrays.toString(Wrap.lines(widths, 10, room)));
    }

    static void testEverythingThatFitsStaysOnOneLine() {
        lines("[]", 100);
        lines("[0, 0, 0]", 110, 30, 30, 30); // 30 + 10 + 30 + 10 + 30, exactly the room
    }

    static void testWhatDoesNotFitGoesToTheNextLine() {
        lines("[0, 0, 1]", 109, 30, 30, 30);
        lines("[0, 1, 1, 2]", 100, 80, 40, 40, 40);
    }

    static void testAnItemWiderThanTheRoomHasItsOwnLine() {
        lines("[0, 1, 2]", 100, 150, 150, 20);
    }
}
