package io.seedpipe.tv;

/** Where a row of buttons breaks into lines. Plain Java, so the JVM tests cover it. */
final class Wrap {
    private Wrap() {}

    /**
     * The line (from 0) of each item when items {@code widths} wide, {@code gap} apart, fill lines
     * of {@code room} in order. An item wider than the room gets a line of its own.
     */
    static int[] lines(int[] widths, int gap, int room) {
        int[] lines = new int[widths.length];
        int line = 0;
        int used = 0;
        for (int i = 0; i < widths.length; i++) {
            if (used > 0 && used + gap + widths[i] > room) {
                line++;
                used = 0;
            }
            used += (used > 0 ? gap : 0) + widths[i];
            lines[i] = line;
        }
        return lines;
    }
}
