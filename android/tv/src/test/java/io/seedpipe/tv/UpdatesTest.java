package io.seedpipe.tv;

import static io.seedpipe.tv.Tests.check;
import static io.seedpipe.tv.Tests.eq;

final class UpdatesTest {
    private UpdatesTest() {}

    /** The same codes .github/scripts/version.sh gives (bin/seedpipe/tests/release_scripts.rs). */
    static void testVersionCodesMatchTheReleaseScript() {
        eq(10099, Updates.versionCode("0.1.0"));
        eq(10001, Updates.versionCode("0.1.0-rc.1"));
        eq(10098, Updates.versionCode("0.1.0-rc.98"));
        eq(10020399, Updates.versionCode("1.2.3"));
        eq(2099999999L, Updates.versionCode("209.999.99"));
        check(Updates.versionCode("0.1.1") > Updates.versionCode("0.1.0"), "a patch is newer");
        check(Updates.versionCode("0.2.0-rc.1") > Updates.versionCode("0.1.99"), "a candidate is newer than the last minor");
        check(Updates.versionCode("0.2.0") > Updates.versionCode("0.2.0-rc.9"), "a release is newer than its candidates");
    }

    static void testOtherVersionsHaveNoCode() {
        for (String bad : new String[]{null, "", "1.2", "1.2.3.4", "01.2.3", "1.2.3-rc.0", "1.2.3-rc.99", "1.2.3-beta.1",
                "1.2.3-dirty", "210.0.0", "1.1000.0", "1.2.100", "v1.2.3", " 1.2.3", "99999999999999999999.0.0"}) {
            eq(-1, Updates.versionCode(bad));
        }
    }

    static void testTagsNameVersions() {
        eq("0.2.0", Updates.version("v0.2.0"));
        eq("0.2.0-rc.3", Updates.version("v0.2.0-rc.3"));
        eq("0.2.0", Updates.version("0.2.0"));
        eq(null, Updates.version("nightly"));
        eq(null, Updates.version("vv0.2.0"));
        eq(null, Updates.version(null));
    }

    static void testTheReleaseApkIsOffered() {
        eq("seedpipe-tv-0.2.0.apk", Updates.apkName("0.2.0"));
        eq("seedpipe-tv-0.2.0-yaos.apk", Updates.yaosApkName("0.2.0"));
        eq("seedpipe-tv-0.2.0-armeabi-v7a.apk", Updates.apkName("0.2.0", Updates.abi(false)));
        eq("seedpipe-tv-0.2.0-arm64-v8a.apk", Updates.apkName("0.2.0", Updates.abi(true)));
    }

    /** A checked download waits in the cache under its release name: clean-up must know its version. */
    static void testDownloadedApksNameTheirVersion() {
        eq("0.2.0", Updates.versionOfApk(Updates.apkName("0.2.0")));
        eq("0.2.0", Updates.versionOfApk(Updates.apkName("0.2.0", "armeabi-v7a")));
        eq("0.2.0", Updates.versionOfApk(Updates.apkName("0.2.0", "arm64-v8a")));
        for (String other : new String[]{"", "seedpipe-tv-0.2.0.apk.part", "seedpipe-tv-0.2.0-arm64-v8a.apk.part",
                "seedpipe-tv-0.2.0-yaos.apk", "seedpipe-tv-0.2.0-x86.apk", "seedpipe-tv-.apk", "other-0.2.0.apk"}) {
            eq(null, Updates.versionOfApk(other));
        }
    }

    static void testChecksumsAreFoundByExactName() {
        String a = "a".repeat(64), b = "B".repeat(64), c = "c".repeat(64);
        String sums = a + "  seedpipe-0.2.0-x86_64-linux.tar.gz\n"
                + b + " *seedpipe-tv-0.2.0.apk\r\n"
                + c + "  seedpipe-tv-0.2.0-debug-signed.apk\n";
        eq("b".repeat(64), Updates.sha256For(sums, "seedpipe-tv-0.2.0.apk"));
        eq(c, Updates.sha256For(sums, "seedpipe-tv-0.2.0-debug-signed.apk"));
        eq(null, Updates.sha256For(sums, "seedpipe-tv-0.2.apk"));
        eq(null, Updates.sha256For("abc  seedpipe-tv-0.2.0.apk\n", "seedpipe-tv-0.2.0.apk"));
        eq(null, Updates.sha256For(null, "seedpipe-tv-0.2.0.apk"));
    }

    static void testOnlyThisRepositorysReleaseFilesAreTrusted() {
        String base = "https://github.com/lieranderl/seedpipe/releases/download/v0.2.0/";
        check(Updates.trusted(base + "seedpipe-tv-0.2.0.apk", "0.2.0"), "the release's own file");
        check(!Updates.trusted(base + "seedpipe-tv-0.2.0.apk", "0.3.0"), "another release's file");
        check(!Updates.trusted("http://github.com/lieranderl/seedpipe/releases/download/v0.2.0/seedpipe-tv-0.2.0.apk", "0.2.0"), "cleartext");
        check(!Updates.trusted("https://github.com/someone/seedpipe/releases/download/v0.2.0/seedpipe-tv-0.2.0.apk", "0.2.0"), "a fork");
        check(!Updates.trusted("https://github.com.evil.example/lieranderl/seedpipe/releases/download/v0.2.0/x.apk", "0.2.0"), "a lookalike host");
        check(!Updates.trusted(base + "../../v0.1.0/seedpipe-tv-0.1.0.apk", "0.2.0"), "a climb out");
        check(!Updates.trusted(base + "seedpipe-tv-0.2.0.apk?x=1", "0.2.0"), "a query");
        check(!Updates.trusted(null, "0.2.0"), "nothing");
    }

    static void testHex() {
        eq("00ff10", Updates.hex(new byte[]{0, (byte) 0xff, 0x10}));
    }

    static void testEachReleaseIsToldOfOnce() {
        check(Updates.shouldNotify("0.3.0", null), "the first one");
        check(!Updates.shouldNotify("0.3.0", "0.3.0"), "told of already");
        check(Updates.shouldNotify("0.3.1", "0.3.0"), "a newer one");
        check(!Updates.shouldNotify("0.3.0", "0.3.1"), "GitHub's newest went back");
        check(Updates.shouldNotify("0.3.0", "garbage"), "an unreadable record");
        check(!Updates.shouldNotify(null, null), "nothing available");
        check(!Updates.shouldNotify("nightly", null), "no release version");
    }

    static void testFailedLookUpsWaitADay() {
        long day = Updates.RETRY_INTERVAL_MS;
        check(Updates.due(0, 1000), "never tried");
        check(!Updates.due(1000, 1000 + day - 1), "within a day");
        check(Updates.due(1000, 1000 + day), "a day later");
        check(Updates.due(5000, 1000), "the clock went back");
    }

    static void testProgress() {
        eq("1.5 MiB of 40.0 MiB", Updates.progress(1536 * 1024, 40L * 1024 * 1024));
        eq("0.0 MiB", Updates.progress(0, -1));
    }
}
