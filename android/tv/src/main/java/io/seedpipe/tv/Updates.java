package io.seedpipe.tv;

import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The plain-Java half of the in-app updater ({@link Updater}): release versions and their
 * versionCodes, the APK's file name, SHA256SUMS lines and which download URLs to trust. Plain
 * Java, so the JVM tests cover it.
 */
final class Updates {
    /** The repository whose GitHub releases carry the APK (docs/release.md). */
    static final String REPOSITORY = "lieranderl/seedpipe";
    /**
     * The newest published stable release: GitHub leaves drafts and pre-releases (release
     * candidates) out of "latest", so a stable install is offered stable releases only.
     */
    static final String LATEST = "https://api.github.com/repos/" + REPOSITORY + "/releases/latest";
    /** Where every release file downloads from before GitHub redirects it to its storage host. */
    static final String DOWNLOADS = "https://github.com/" + REPOSITORY + "/releases/download/";
    /** The releases page, for a release that cannot be installed from the app. */
    static final String RELEASES_PAGE = "https://github.com/" + REPOSITORY + "/releases";
    /** At most this long for the APK: the release APK is tens of MiB; anything larger is not ours. */
    static final long MAX_APK_BYTES = 256L * 1024 * 1024;
    /** At most this long for SHA256SUMS, which lists a few dozen files. */
    static final int MAX_SUMS_BYTES = 64 * 1024;

    private static final String ARMV7 = "armeabi-v7a";
    private static final String ARM64 = "arm64-v8a";

    /** A look-up of the engine's release that did not end in an offer is tried again at most this often. */
    static final long RETRY_INTERVAL_MS = 24L * 60 * 60 * 1000;

    /** MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N, as .github/scripts/version.sh accepts. */
    private static final Pattern VERSION =
            Pattern.compile("(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)(?:-rc\\.([1-9][0-9]?))?");
    /** A sha256sum line: the digest, then two spaces (text) or a space and '*' (binary), then the name. */
    private static final Pattern SUM = Pattern.compile("([0-9a-fA-F]{64}) [ *](.+)");

    private Updates() {}

    /** The version a release tag names: "v0.2.0" → "0.2.0"; null when it is no release version. */
    static String version(String tag) {
        if (tag == null) return null;
        String version = tag.startsWith("v") ? tag.substring(1) : tag;
        return versionCode(version) > 0 ? version : null;
    }

    /**
     * The APK versionCode of {@code version}, as .github/scripts/version.sh derives it:
     * major*10000000 + minor*10000 + patch*100 + (99, or N for -rc.N). -1 for anything else,
     * including a version too large for a versionCode.
     */
    static long versionCode(String version) {
        if (version == null) return -1;
        Matcher match = VERSION.matcher(version);
        if (!match.matches()) return -1;
        long major, minor, patch;
        try {
            major = Long.parseLong(match.group(1));
            minor = Long.parseLong(match.group(2));
            patch = Long.parseLong(match.group(3));
        } catch (NumberFormatException tooLong) {
            return -1;
        }
        int suffix = match.group(4) == null ? 99 : Integer.parseInt(match.group(4));
        if (major > 209 || minor > 999 || patch > 99 || suffix > 99 || (match.group(4) != null && suffix > 98)) return -1;
        return major * 10_000_000 + minor * 10_000 + patch * 100 + suffix;
    }

    /** The release-signed APK's file name, with the libraries for every ABI; the debug-signed one ("-debug-signed.apk") is never offered. */
    static String apkName(String version) {
        return "seedpipe-tv-" + version + ".apk";
    }

    /** The smaller release APK with the library for {@code abi} alone (android/tv/build.sh --abi). */
    static String apkName(String version, String abi) {
        return "seedpipe-tv-" + version + "-" + abi + ".apk";
    }

    /**
     * The ABI of a running app process. The process and not the device: it is what the installed
     * APK runs as, and a 64-bit processor under a 32-bit Android takes armeabi-v7a only.
     */
    static String abi(boolean process64Bit) {
        return process64Bit ? ARM64 : ARMV7;
    }

    /** The version in a file name {@link #apkName} gives, with an ABI or without; null for any other. */
    static String versionOfApk(String name) {
        if (!name.startsWith("seedpipe-tv-") || !name.endsWith(".apk")) return null;
        String version = name.substring("seedpipe-tv-".length(), name.length() - ".apk".length());
        for (String abi : new String[]{ARMV7, ARM64}) {
            if (version.endsWith("-" + abi)) version = version.substring(0, version.length() - abi.length() - 1);
        }
        return versionCode(version) > 0 ? version : null;
    }

    /**
     * The APK for Yandex stations (android/tv/build.sh --yaos), which leaves out the permission
     * to install updates: the app names this file for the viewer to install themselves.
     */
    static String yaosApkName(String version) {
        return "seedpipe-tv-" + version + "-yaos.apk";
    }

    /** The lowercase SHA-256 that a SHA256SUMS text gives {@code name}, or null when it lists none. */
    static String sha256For(String sums, String name) {
        if (sums == null || name == null) return null;
        for (String line : sums.split("\r?\n")) {
            Matcher match = SUM.matcher(line.trim());
            if (match.matches() && match.group(2).equals(name)) return match.group(1).toLowerCase(Locale.ROOT);
        }
        return null;
    }

    /**
     * Whether a release file's URL is this repository's, over HTTPS: what the release lists is
     * checked before anything downloads. GitHub then redirects it to its storage host over HTTPS
     * (the network security config refuses cleartext), and the APK must still match SHA256SUMS and
     * be signed by the installed app's key.
     */
    static boolean trusted(String url, String version) {
        return url != null && version != null && url.startsWith(DOWNLOADS + "v" + version + "/")
                && url.indexOf('?') < 0 && url.indexOf('#') < 0 && !url.contains("/../");
    }

    /** Lowercase hex of {@code bytes}. */
    static String hex(byte[] bytes) {
        StringBuilder text = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) text.append(Character.forDigit((b >> 4) & 0xf, 16)).append(Character.forDigit(b & 0xf, 16));
        return text.toString();
    }

    /**
     * Whether the engine's daily check found a version to tell of in a notification: one newer
     * than the last told of ({@code lastNotified}, null before any), so each release is told of
     * once, and never an older one when GitHub's newest goes back.
     */
    static boolean shouldNotify(String available, String lastNotified) {
        long code = versionCode(available);
        return code > 0 && code > versionCode(lastNotified);
    }

    /** Whether a look-up that did not end in an offer may run again: never tried, a day later, or the clock went back. */
    static boolean due(long lastTry, long now) {
        return lastTry <= 0 || now < lastTry || now - lastTry >= RETRY_INTERVAL_MS;
    }

    /** "12.3 MiB of 40.1 MiB" or "12.3 MiB" when the total is unknown. */
    static String progress(long done, long total) {
        String got = mib(done);
        return total > 0 ? I18n.f("%1$s of %2$s", got, mib(total)) : got;
    }

    private static String mib(long bytes) {
        return String.format(Locale.ROOT, "%.1f MiB", bytes / (1024.0 * 1024.0));
    }
}
