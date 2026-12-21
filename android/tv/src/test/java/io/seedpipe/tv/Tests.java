package io.seedpipe.tv;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.Arrays;
import java.util.Comparator;
import java.util.Objects;

/**
 * Runs the TV app's JVM tests with only a JDK (no test framework to download): every static,
 * argument-free method whose name starts with "test" in the {@link #SUITES}. Prints each failure
 * and exits 1 if any failed. android/tv/test.sh compiles and runs it.
 */
public final class Tests {
    private static final Class<?>[] SUITES = {
        BufferChoiceTest.class,
        CanvasTest.class,
        CacheBurstTest.class,
        EpisodesTest.class,
        ExitReasonsTest.class,
        FormatTest.class,
        I18nTest.class,
        LinksTest.class,
        MemoryPressureTest.class,
        PosterCacheTest.class,
        PosterHostsTest.class,
        SearchTest.class,
        StartFileTest.class,
        StreamWatchTest.class,
        UpdatesTest.class,
        VideoTest.class,
        WatchNextPlanTest.class,
        WrapTest.class,
    };

    private Tests() {}

    public static void main(String[] args) {
        // The suites expect English whatever the machine's language (I18nTest switches it itself).
        java.util.Locale.setDefault(java.util.Locale.ENGLISH);
        int passed = 0;
        int failed = 0;
        for (Class<?> suite : SUITES) {
            Method[] methods = suite.getDeclaredMethods();
            Arrays.sort(methods, Comparator.comparing(Method::getName));
            for (Method method : methods) {
                if (!method.getName().startsWith("test") || !Modifier.isStatic(method.getModifiers())
                        || method.getParameterCount() != 0) {
                    continue;
                }
                String name = suite.getSimpleName() + "." + method.getName();
                try {
                    method.setAccessible(true);
                    method.invoke(null);
                    passed++;
                } catch (InvocationTargetException error) {
                    failed++;
                    System.err.println("FAIL " + name);
                    error.getCause().printStackTrace();
                } catch (ReflectiveOperationException error) {
                    failed++;
                    System.err.println("FAIL " + name + ": " + error);
                }
            }
        }
        System.out.println(passed + " passed, " + failed + " failed");
        if (failed > 0 || passed == 0) System.exit(1);
    }

    /** Fails the running test unless {@code expected} equals {@code actual}. */
    static void eq(Object expected, Object actual) {
        if (!Objects.equals(expected, actual)) {
            throw new AssertionError("expected <" + expected + "> but was <" + actual + ">");
        }
    }

    /** As above for numbers (an int widens), so 0 and 0L compare equal. */
    static void eq(long expected, long actual) {
        if (expected != actual) throw new AssertionError("expected <" + expected + "> but was <" + actual + ">");
    }

    /** Fails the running test with {@code what} unless {@code condition} holds. */
    static void check(boolean condition, String what) {
        if (!condition) throw new AssertionError(what);
    }
}
