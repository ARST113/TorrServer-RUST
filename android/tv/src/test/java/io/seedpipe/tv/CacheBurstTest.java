package io.seedpipe.tv;

import static io.seedpipe.tv.CacheBurst.GIB;
import static io.seedpipe.tv.CacheBurst.MIB;
import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

final class CacheBurstTest {
    private CacheBurstTest() {}

    /** RT-G2-like: 3.4 GiB of RAM, a 216 MiB low-memory threshold. */
    private static final long TOTAL = 3482L * MIB;
    private static final long THRESHOLD = 216 * MIB;

    private static long read(CacheBurst burst, long nowMs, long available) {
        return burst.update(nowMs, false, TOTAL, available, THRESHOLD, false);
    }

    /** Plenty of memory: the allowance grows a step per reading up to the most allowed. */
    static void testGrowsInStepsWithRoomToSpare() {
        CacheBurst burst = new CacheBurst();
        long available = THRESHOLD + 2 * GIB;
        eq(32 * MIB, read(burst, 0, available));
        eq(64 * MIB, read(burst, 5_000, available));
        eq(96 * MIB, read(burst, 10_000, available));
        eq(128 * MIB, read(burst, 15_000, available));
        eq(128 * MIB, read(burst, 20_000, available));
        eq(128 * MIB, burst.allowance());
    }

    static void testNeverOnSmallOrLowRamDevices() {
        CacheBurst burst = new CacheBurst();
        eq(0, burst.update(0, true, TOTAL, 2 * GIB, THRESHOLD, false));
        eq(0, burst.update(0, false, 2 * GIB - MIB, 1536 * MIB, THRESHOLD, false));
        eq(0, burst.update(0, false, TOTAL, 0, THRESHOLD, false));
    }

    /** Starting needs 1 GiB above the threshold: the RT-G2's ~1.5 GiB available idle qualifies. */
    static void testStartsOnlyWithTheFullMargin() {
        CacheBurst burst = new CacheBurst();
        eq(0, read(burst, 0, THRESHOLD + CacheBurst.GROW_MARGIN - 1));
        check(read(burst, 5_000, 1536 * MIB) > 0, "1.5 GiB available on a 3.4 GiB box");
    }

    /**
     * Once running, the burst's own memory does not end it: taking all it was allowed still
     * leaves more than the keep margin, so the allowance holds.
     */
    static void testTheBurstsOwnMemoryDoesNotFlap() {
        CacheBurst burst = new CacheBurst();
        long available = THRESHOLD + CacheBurst.GROW_MARGIN;
        long allowance = 0;
        for (int i = 0; i < 6; i++) allowance = read(burst, i * 5_000L, available);
        eq(CacheBurst.MAX_ALLOWANCE, allowance);
        eq(allowance, read(burst, 30_000, available - allowance));
    }

    /** As memory gets tight the allowance shrinks with it, and ends at the keep margin. */
    static void testShrinksAsMemoryGetsTight() {
        CacheBurst burst = new CacheBurst();
        for (int i = 0; i < 6; i++) read(burst, i * 5_000L, THRESHOLD + 2 * GIB);
        eq(64 * MIB, read(burst, 30_000, THRESHOLD + CacheBurst.KEEP_MARGIN + 70 * MIB));
        eq(0, read(burst, 35_000, THRESHOLD + CacheBurst.KEEP_MARGIN));
        // Back above the keep margin is not enough to start again: that takes the full margin.
        eq(0, read(burst, 40_000, THRESHOLD + CacheBurst.KEEP_MARGIN + 100 * MIB));
        eq(32 * MIB, read(burst, 45_000, THRESHOLD + CacheBurst.GROW_MARGIN));
    }

    /** A trim level that asks for memory, or lowMemory, ends the burst and keeps it off a while. */
    static void testPressureEndsItAndHoldsItOff() {
        check(CacheBurst.pressureLevel(MemoryPressure.RUNNING_LOW), "running low");
        check(CacheBurst.pressureLevel(MemoryPressure.RUNNING_CRITICAL), "running critical");
        check(CacheBurst.pressureLevel(MemoryPressure.COMPLETE), "complete");
        check(!CacheBurst.pressureLevel(MemoryPressure.UI_HIDDEN), "the player opening");
        check(!CacheBurst.pressureLevel(MemoryPressure.RUNNING_MODERATE), "moderate");

        CacheBurst burst = new CacheBurst();
        long plenty = THRESHOLD + 2 * GIB;
        read(burst, 0, plenty);
        eq(0, burst.pressure(1_000));
        eq(0, burst.allowance());
        eq(0, read(burst, 1_000 + CacheBurst.PRESSURE_HOLD_MS - 1, plenty));
        eq(32 * MIB, read(burst, 1_000 + CacheBurst.PRESSURE_HOLD_MS, plenty));

        eq(0, burst.update(70_000, false, TOTAL, plenty, THRESHOLD, true));
        eq(0, read(burst, 75_000, plenty));
        eq(32 * MIB, read(burst, 70_000 + CacheBurst.PRESSURE_HOLD_MS, plenty));
    }

    /** An unknown threshold (0) counts the whole available memory as headroom. */
    static void testUnknownThresholdUsesAvailableAlone() {
        eq(32 * MIB, new CacheBurst().update(0, false, TOTAL, 2 * GIB, 0, false));
    }

    /** Settings compares what the engine would do: every burst within the cache is off. */
    static void testABurstWithinTheCacheIsOff() {
        eq(192, CacheBurst.ceiling(192, 32));
        eq(0, CacheBurst.ceiling(128, 128));
        eq(0, CacheBurst.ceiling(64, 128));
        eq(0, CacheBurst.ceiling(0, 32));
    }
}
