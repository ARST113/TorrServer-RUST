package io.seedpipe.tv;

/**
 * How far the engine's cache may grow above its configured size while a stream downloads flat
 * out (the engine's cache burst), from the device's memory. Plain Java, so the JVM tests cover
 * it; the service feeds it {@code ActivityManager}'s numbers with each status poll and the trim
 * levels it gets, and hands the result to the engine ({@code burstAllowanceNative}).
 *
 * <p>Staying small is always safe and growing never is, so the policy grants memory only with a
 * wide margin and takes it back at the first sign of pressure, before the low-memory killer could
 * pick this process:
 * <ul>
 *   <li>nothing on a low-RAM device or one under {@link #MIN_TOTAL};</li>
 *   <li>nothing while the system says memory is low ({@code MemoryInfo.lowMemory}), on a trim
 *       level that asks for memory back, or within {@link #PRESSURE_HOLD_MS} of either;</li>
 *   <li>a burst starts only with {@link #GROW_MARGIN} available above the low-memory threshold,
 *       grows by at most {@link #STEP} per reading up to {@link #MAX_ALLOWANCE}, keeps
 *       {@link #KEEP_MARGIN} above the threshold however much it holds, and ends when that
 *       margin is gone. The gap between the two margins is larger than the burst itself, so the
 *       burst's own memory never makes it end (no flapping).</li>
 * </ul>
 * The engine's own limit, the setting {@code cache_burst_mib} (128 MiB in all by default on TV),
 * caps the total cache whatever is allowed here.
 */
final class CacheBurst {
    static final long MIB = 1L << 20;
    static final long GIB = 1L << 30;
    /** Devices with less RAM than this never burst. */
    static final long MIN_TOTAL = 2 * GIB;
    /** Memory available above the low-memory threshold that a burst needs to start. */
    static final long GROW_MARGIN = GIB;
    /** Memory available above the threshold that a running burst always leaves. */
    static final long KEEP_MARGIN = 768 * MIB;
    /** The most the cache may grow above its configured size. */
    static final long MAX_ALLOWANCE = 128 * MIB;
    /** The most the allowance grows per reading (one status poll, 5 s while streaming). */
    static final long STEP = 32 * MIB;
    /** The allowance moves in whole steps of this size, so small swings change nothing. */
    static final long ROUND = 8 * MIB;
    /** How long pressure keeps the burst off. */
    static final long PRESSURE_HOLD_MS = 60_000;

    /** The bytes allowed now. */
    private long allowance;
    /** When pressure was last seen (elapsedRealtime), -1 before. */
    private long pressureAtMs = -1;

    /**
     * Whether an {@code onTrimMemory} level asks for memory back: running low or critical, or the
     * levels {@link MemoryPressure#trimPercent} trims for. Not UI_HIDDEN (the player opening) nor
     * RUNNING_MODERATE.
     */
    static boolean pressureLevel(int level) {
        return MemoryPressure.trimPercent(level) > 0;
    }

    /**
     * How far the cache can grow in all, in MiB, or 0 when it cannot: the engine bursts only to a
     * size above the memory cache (a burst at or under it is off), as the web console shows it.
     */
    static int ceiling(int burstMib, int cacheMib) {
        return burstMib > cacheMib ? burstMib : 0;
    }

    /** Memory pressure at {@code nowMs}: no burst now nor for {@link #PRESSURE_HOLD_MS}. Returns 0. */
    synchronized long pressure(long nowMs) {
        allowance = 0;
        pressureAtMs = nowMs;
        return 0;
    }

    /**
     * The allowance for one reading of {@code ActivityManager}: {@code lowRamDevice} from
     * {@code isLowRamDevice()}, the rest from {@code MemoryInfo} ({@code totalMem},
     * {@code availMem}, {@code threshold}, {@code lowMemory}), at {@code nowMs}. Bytes the cache
     * may grow above its configured size; 0 shrinks it back at once.
     */
    synchronized long update(long nowMs, boolean lowRamDevice, long total, long available, long threshold,
            boolean lowMemory) {
        if (lowMemory) pressureAtMs = nowMs;
        boolean held = pressureAtMs >= 0 && nowMs - pressureAtMs < PRESSURE_HOLD_MS;
        if (lowRamDevice || total < MIN_TOTAL || available <= 0 || held) return allowance = 0;
        long headroom = available - Math.max(threshold, 0);
        if (allowance == 0 && headroom < GROW_MARGIN) return 0;
        long target = Math.max(0, Math.min(MAX_ALLOWANCE, headroom - KEEP_MARGIN)) / ROUND * ROUND;
        return allowance = Math.min(target, allowance + STEP);
    }

    /** The bytes allowed now. */
    synchronized long allowance() {
        return allowance;
    }
}
