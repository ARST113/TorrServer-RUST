package io.seedpipe.tv;

/**
 * The screen the layout is drawn for. Plain Java, so the JVM tests cover it.
 *
 * <p>Every screen is laid out for a TV's 960 x 540 dp landscape canvas (a 1080p TV at density
 * 2). On phones and tablets the same layout runs in landscape, and a display with less room than
 * that canvas gets a lower density, so the TV layout fits it scaled down rather than being cut
 * or crowded. A display with more room keeps its own density: the layout already grows to fill
 * a wider screen.
 */
final class Canvas {
    static final int WIDTH_DP = 960, HEIGHT_DP = 540;
    /** Below this, text and touch targets get too small to use: a phone this small is not fitted further. */
    static final int LEAST_DPI = 160;

    private Canvas() {}

    /**
     * The density (dpi) at which a display of these pixel sides (in either orientation) holds the
     * whole canvas in landscape: its own {@code densityDpi} when that already fits, otherwise the
     * highest density that fits, never below {@link #LEAST_DPI}.
     */
    static int fitDensityDpi(int widthPx, int heightPx, int densityDpi) {
        int longPx = Math.max(widthPx, heightPx), shortPx = Math.min(widthPx, heightPx);
        if (longPx <= 0 || shortPx <= 0 || densityDpi <= 0) return densityDpi;
        // dp = px * 160 / dpi, so the canvas fits while dpi <= px * 160 / canvas dp.
        int fit = (int) Math.min((long) longPx * 160 / WIDTH_DP, (long) shortPx * 160 / HEIGHT_DP);
        return Math.min(densityDpi, Math.max(LEAST_DPI, fit));
    }
}
