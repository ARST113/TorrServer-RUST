package io.seedpipe.tv;

import android.net.Uri;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.io.InterruptedIOException;
import java.util.Collections;
import java.util.concurrent.ConcurrentHashMap;
import org.json.JSONArray;
import org.json.JSONObject;

final class SeedpipeApi {
    private static final String TAG = "Seedpipe";
    private static final String TORRENTS = "/api/v1/torrents";
    /** Continue watching: files that stopped part-way, newest first. */
    private static final String CONTINUE_WATCHING = "/api/v1/resume?limit=20";
    private static final String STATUS = "/api/v1/status";
    /** Apps asking for the token ({@link AccessPrompt}). */
    private static final String ACCESS_REQUESTS = "/api/v1/access/requests";
    private static final String PAIRING = "/api/v1/pairing";
    /** Read timeout for the short status calls polled while buffering. */
    private static final int POLL_TIMEOUT = 5000;
    /** Read timeout for starting a prebuffer: the server may first load a stored torrent (up to 20 s). */
    private static final int PREBUFFER_START_TIMEOUT = 25000;
    /** Read timeout for adding a magnet: the server waits up to 20 s for its metadata. */
    private static final int ADD_TIMEOUT = 25000;
    /** Read timeout for everything else: the server answers at once, so a long wait means it is wedged. */
    private static final int DEFAULT_TIMEOUT = 15000;
    static final String TOO_SLOW = "too_slow";
    /** The connection each thread has open, so {@link #abort} can cut a cancelled request off. */
    private static final ConcurrentHashMap<Thread, HttpURLConnection> OPEN = new ConcurrentHashMap<>();
    private final String origin;
    private final String token;
    private final boolean webConsole;
    private final boolean lanControl;
    private final boolean webApps;

    SeedpipeApi(String origin, String token, boolean webConsole, boolean lanControl, boolean webApps) {
        this.origin = origin;
        this.token = token;
        this.webConsole = webConsole;
        this.lanControl = lanControl;
        this.webApps = webApps;
    }

    /** Whether this engine serves the phone console at /ui. */
    boolean webConsole() { return webConsole; }

    /** Whether this engine's API answers other devices on the network that send the token. */
    boolean lanControl() { return lanControl; }

    /** Whether web pages of any origin (Lampa) may call this engine's API with the token. */
    boolean webApps() { return webApps; }

    /** This server's address on the TV itself, for apps running here. */
    String localOrigin() { return origin; }

    String consoleUrl() { return origin + "/ui"; }

    /** This server's address for other devices on the network, or null offline. */
    String lanOrigin() {
        String address = lanAddress();
        return address == null ? null : "http://" + address + ":" + Uri.parse(origin).getPort();
    }

    /** The console address other devices on the network can open, or null offline. */
    String lanConsoleUrl() {
        String lan = lanOrigin();
        return lan == null ? null : lan + "/ui";
    }

    /**
     * The LAN console address that also signs the browser in with the one-time pairing
     * {@code code} (in the fragment, which the browser never sends), or null offline.
     */
    String pairingUrl(String code) {
        String console = lanConsoleUrl();
        return console == null ? null : console + "#code=" + Uri.encode(code);
    }

    /**
     * A new one-time pairing code ({@code POST /api/v1/pairing}): {@code code} ("XXXX-XXXX") and
     * {@code expires_in_secs}. It replaces the last one and works once.
     */
    JSONObject pairingCode() throws Exception {
        // An empty body: some HttpURLConnection versions refuse a POST without one.
        return new JSONObject(request("POST", PAIRING, new byte[0], "application/json", DEFAULT_TIMEOUT));
    }

    /** The apps waiting to be allowed, oldest first ({@code GET /api/v1/access/requests}). */
    JSONArray accessRequests() throws Exception {
        return new JSONArray(request("GET", ACCESS_REQUESTS, null, null, POLL_TIMEOUT));
    }

    /** Gives the app of a request the token, or refuses it. */
    void answerAccess(String id, boolean allow) throws Exception {
        String path = ACCESS_REQUESTS + "/" + Uri.encode(id);
        if (allow) request("POST", path + "/allow", new byte[0], "application/json", DEFAULT_TIMEOUT);
        else request("DELETE", path, null, null, DEFAULT_TIMEOUT);
    }

    /** This client after the engine turned Web apps or Control from network on by itself. */
    SeedpipeApi opened(boolean lanControl, boolean webApps) {
        return new SeedpipeApi(origin, token, webConsole, lanControl, webApps);
    }

    private static String lanAddress() {
        String fallback = null;
        try {
            for (NetworkInterface face : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                if (!face.isUp() || face.isLoopback()) continue;
                for (InetAddress address : Collections.list(face.getInetAddresses())) {
                    if (!(address instanceof Inet4Address) || address.isLoopbackAddress()) continue;
                    if (address.isSiteLocalAddress()) return address.getHostAddress();
                    if (fallback == null) fallback = address.getHostAddress();
                }
            }
        } catch (SocketException | NullPointerException error) {
            Log.w(TAG, "Listing network interfaces failed", error);
            // No interfaces to report.
        }
        return fallback;
    }

    String managementToken() { return token; }

    JSONArray torrents() throws Exception {
        return new JSONArray(request(TORRENTS, null, null));
    }

    /** The library listing for the periodic refresh, with a short read timeout (the next tick retries). */
    JSONArray torrentsPoll() throws Exception {
        return new JSONArray(request("GET", TORRENTS, null, null, POLL_TIMEOUT));
    }

    /**
     * Files that stopped part-way across the library, newest first ({@code GET /api/v1/resume}),
     * with a short read timeout: it rides along with the library poll.
     */
    JSONArray continueWatching() throws Exception {
        return new JSONArray(request("GET", CONTINUE_WATCHING, null, null, POLL_TIMEOUT));
    }

    /** Removes a torrent from the library ({@code DELETE /api/v1/torrents/{hash}}). */
    void remove(String hash) throws Exception {
        request("DELETE", torrent(hash), null, null, DEFAULT_TIMEOUT);
    }

    /**
     * Edits a torrent's details ({@code PATCH /api/v1/torrents/{hash}}): any of {@code category},
     * {@code title}, {@code original_title} and {@code poster_url}. Omitted fields are kept; null or
     * "" clears a text field. Returns the updated torrent summary.
     */
    JSONObject edit(String hash, JSONObject details) throws Exception {
        return new JSONObject(request("PATCH", torrent(hash), details.toString().getBytes(StandardCharsets.UTF_8),
                "application/json", DEFAULT_TIMEOUT));
    }

    JSONArray files(String hash) throws Exception {
        return new JSONArray(request(torrent(hash) + "/files", null, null));
    }

    JSONObject mediaInfo(String hash, int index) throws Exception {
        return new JSONObject(request("GET", torrent(hash) + "/files/" + index + "/info",
                null, null, POLL_TIMEOUT));
    }

    /** Fetch the beginning briefly without moving an existing playback buffer. */
    JSONObject probeMediaInfo(String hash, int index) throws Exception {
        JSONObject info = mediaInfo(hash, index);
        if (!info.isNull("tracks")) return info;
        String path = prebufferPath(hash, index);
        JSONObject body = new JSONObject().put("seconds", 1).put("new_session", true);
        JSONObject started = new JSONObject(request("POST", path,
                body.toString().getBytes(StandardCharsets.UTF_8), "application/json", PREBUFFER_START_TIMEOUT));
        String session = path + "/" + started.getLong("session_id");
        try {
            for (int attempt = 0; attempt < 12; attempt++) {
                info = mediaInfo(hash, index);
                if (!info.isNull("tracks")) break;
                Thread.sleep(500);
            }
            return info;
        } finally {
            try {
                request("DELETE", session, null, null, POLL_TIMEOUT);
            } catch (IOException ignored) {
                // A failed cleanup is bounded by the server's lease.
            }
        }
    }

    /** Adds a magnet link or info hash; returns the torrent summary. */
    JSONObject addLink(String link) throws Exception {
        JSONObject payload = new JSONObject().put("link", link);
        return new JSONObject(request("POST", TORRENTS, payload.toString().getBytes(StandardCharsets.UTF_8),
                "application/json", ADD_TIMEOUT));
    }

    /** Uploads a .torrent file; returns the torrent summary. */
    JSONObject addFile(InputStream input) throws Exception {
        return new JSONObject(request(TORRENTS, read(input, 16 * 1024 * 1024), "application/x-bittorrent"));
    }

    /**
     * Cuts off the request {@code thread} is making, if any: its connection closes and the call
     * fails at once. With {@link Thread#interrupt} the thread makes no further calls.
     */
    static void abort(Thread thread) {
        HttpURLConnection connection = OPEN.get(thread);
        if (connection != null) connection.disconnect();
    }

    /** Registers another connection {@code thread} has open (the updater's), so {@link #abort} cuts it off too. */
    static void track(Thread thread, HttpURLConnection connection) {
        OPEN.put(thread, connection);
    }

    static void untrack(Thread thread, HttpURLConnection connection) {
        OPEN.remove(thread, connection);
    }

    Uri playback(String hash, int index) throws Exception {
        byte[] payload = new JSONObject().put("file", index).put("ttl_seconds", 14400)
                .toString().getBytes(StandardCharsets.UTF_8);
        String path = new JSONObject(request(torrent(hash) + "/playback", payload, "application/json"))
                .getString("path");
        return streamUri(path);
    }

    /**
     * The query of a playback link for the whole torrent ({@code playback=...}), which opens any
     * of its files, subtitles included; "" when the server needs none.
     */
    String torrentCredential(String hash) throws Exception {
        return torrentCredential(hash, 14400);
    }

    /** {@link #torrentCredential(String)} valid for {@code ttlSeconds} (the server takes up to 43200). */
    String torrentCredential(String hash, int ttlSeconds) throws Exception {
        byte[] payload = new JSONObject().put("ttl_seconds", ttlSeconds).toString().getBytes(StandardCharsets.UTF_8);
        String path = new JSONObject(request(torrent(hash) + "/playback", payload, "application/json"))
                .getString("path");
        int query = path.indexOf('?');
        return query < 0 ? "" : path.substring(query + 1);
    }

    /** The full URL of a stream path the server gave ({@code /stream/...}), with {@code query} if not empty. */
    Uri streamUri(String path, String query) throws IOException {
        return streamUri(query.isEmpty() ? path : path + (path.indexOf('?') < 0 ? "?" : "&") + query);
    }

    private Uri streamUri(String path) throws IOException {
        if (!path.startsWith("/stream/")) throw new IOException("Invalid playback URL");
        return Uri.parse(origin + path);
    }

    /**
     * Starts or refreshes a prebuffer from {@code startBytes} (where playback resumes): {@code buffer}
     * is a {@link BufferChoice}, {@link BufferChoice#AUTO} or seconds of playback. Idempotent per
     * file: a repeat call refreshes the server-side lease. Always sends a JSON body with
     * {@code Content-Type: application/json}, which the server requires.
     */
    Prebuffer prebuffer(String hash, int index, int buffer, long startBytes) throws Exception {
        JSONObject body = new JSONObject().put("seconds", BufferChoice.requestValue(buffer));
        if (startBytes > 0) body.put("start_bytes", startBytes);
        byte[] payload = body.toString().getBytes(StandardCharsets.UTF_8);
        return new Prebuffer(new JSONObject(request("POST", prebufferPath(hash, index), payload,
                "application/json", PREBUFFER_START_TIMEOUT)));
    }

    /** The progress of a running prebuffer; fails with "not found" once its lease has lapsed. */
    Prebuffer prebufferStatus(String hash, int index) throws Exception {
        return new Prebuffer(new JSONObject(request("GET", prebufferPath(hash, index), null, null, POLL_TIMEOUT)));
    }

    /** Live telemetry of one torrent: peers, transfer, cache and its streams. */
    JSONObject torrentStatus(String hash) throws Exception {
        return new JSONObject(request("GET", torrent(hash) + "/status", null, null, POLL_TIMEOUT));
    }

    /** Saves where the player stopped; the server clears the mark near the end. */
    void saveResume(String hash, int index, long positionMs, long durationMs) throws Exception {
        if (index < 0) throw new IOException("Invalid file index");
        JSONObject body = new JSONObject().put("position_ms", Math.max(0, positionMs));
        if (durationMs > 0) body.put("duration_ms", durationMs);
        request("PUT", torrent(hash) + "/files/" + index + "/resume", body.toString().getBytes(StandardCharsets.UTF_8),
                "application/json", POLL_TIMEOUT);
    }

    /** Forgets where a file stopped and that it was watched. */
    void clearResume(String hash, int index) throws Exception {
        if (index < 0) throw new IOException("Invalid file index");
        request("DELETE", torrent(hash) + "/files/" + index + "/resume", null, null, POLL_TIMEOUT);
    }

    /** Marks a file watched (the server drops its resume mark) or unwatched. */
    void setWatched(String hash, int index, boolean watched) throws Exception {
        if (index < 0) throw new IOException("Invalid file index");
        String path = torrent(hash) + "/files/" + index + "/watched";
        // An empty body: some HttpURLConnection versions refuse a PUT without one.
        if (watched) request("PUT", path, new byte[0], "application/json", POLL_TIMEOUT);
        else request("DELETE", path, null, null, POLL_TIMEOUT);
    }

    /** Drops the prebuffer lease so the engine stops fetching ahead for this file. */
    void cancelPrebuffer(String hash, int index) throws Exception {
        request("DELETE", prebufferPath(hash, index), null, null, POLL_TIMEOUT);
    }

    /**
     * The daemon status snapshot ({@code GET /api/v1/status}), one small request for the service
     * notification (not the whole torrent listing); see {@link #streamsActive},
     * {@link #slowStreams} and {@link #availableVersion}.
     */
    JSONObject status() throws Exception {
        return new JSONObject(request("GET", STATUS, null, null, POLL_TIMEOUT));
    }

    JSONObject networkAccess() throws Exception {
        return new JSONObject(request("/api/v1/network-access", null, null));
    }

    JSONObject saveNetworkAccess(JSONObject settings) throws Exception {
        return new JSONObject(request("PUT", "/api/v1/network-access",
                settings.toString().getBytes(StandardCharsets.UTF_8), "application/json", DEFAULT_TIMEOUT));
    }

    /**
     * How many streams are open ({@code streams.active} of {@code GET /api/v1/status}), on this TV
     * or on other devices through the console: a restart would cut them off.
     */
    int activeStreams() throws Exception {
        return streamsActive(status());
    }

    /** {@code streams.active} from a daemon status snapshot, or 0 when absent. */
    static int streamsActive(JSONObject status) {
        JSONObject streams = status.optJSONObject("streams");
        return streams == null ? 0 : Math.max(0, streams.optInt("active"));
    }

    /** {@code streams.slow} from a daemon status snapshot, or 0 when absent. */
    static int slowStreams(JSONObject status) {
        JSONObject streams = status.optJSONObject("streams");
        return streams == null ? 0 : Math.max(0, streams.optInt("slow"));
    }

    /**
     * The newer release the engine's daily check found ({@code update.latest} of a daemon status
     * snapshot, when {@code update.available}), or null: none, the check is off, or no release
     * version.
     */
    static String availableVersion(JSONObject status) {
        JSONObject update = status.optJSONObject("update");
        if (update == null || !update.optBoolean("available") || update.isNull("latest")) return null;
        String latest = update.optString("latest");
        return Updates.versionCode(latest) > 0 ? latest : null;
    }

    /** The library-row suffix for a torrent summary's health, or "" when it streams fine. */
    static String healthSuffix(JSONObject torrent) {
        return switch (torrent.optString("health")) {
            case TOO_SLOW -> "  ·  " + I18n.t("Slow connection");
            case "marginal" -> "  ·  " + I18n.t("Marginal speed");
            default -> "";
        };
    }

    /** The server's {@code Prebuffer} JSON; unknown rates are -1. */
    static final class Prebuffer {
        final long readyBytes;
        final long targetBytes;
        /** What was asked: the seconds at the media rate, before the memory bound. */
        final long askedBytes;
        /** The cache holds only {@link #targetBytes} of what was asked and cannot grow. */
        final boolean memoryLimited;
        final int percent;
        final boolean ready;
        final String health;
        final long neededBytesPerSec;
        final long downloadBytesPerSec;
        final long etaMillis;
        /** The session sizes itself (Auto). */
        final boolean auto;
        /** Seconds held before ready: what was asked or Auto's choice; -1 while Auto measures. */
        final double seconds;

        Prebuffer(JSONObject json) {
            readyBytes = json.optLong("ready_bytes");
            targetBytes = json.optLong("target_bytes");
            askedBytes = json.optLong("asked_bytes", targetBytes);
            memoryLimited = json.optBoolean("memory_limited");
            percent = Math.max(0, Math.min(100, json.optInt("percent")));
            ready = json.optBoolean("ready");
            health = json.optString("health", "unknown");
            neededBytesPerSec = json.isNull("needed_bytes_per_sec") ? -1 : json.optLong("needed_bytes_per_sec", -1);
            downloadBytesPerSec = json.optLong("download_bytes_per_sec");
            etaMillis = json.isNull("eta_ms") ? -1 : json.optLong("eta_ms", -1);
            auto = json.optBoolean("auto");
            seconds = json.isNull("seconds") ? -1 : json.optDouble("seconds", -1);
        }

        boolean tooSlow() { return TOO_SLOW.equals(health); }
    }

    private String prebufferPath(String hash, int index) throws IOException {
        if (index < 0) throw new IOException("Invalid file index");
        return torrent(hash) + "/files/" + index + "/prebuffer";
    }

    private String torrent(String hash) throws IOException {
        if (!hash.matches("[0-9a-f]{40}")) throw new IOException("Invalid torrent hash");
        return TORRENTS + "/" + hash;
    }

    private String request(String path, byte[] body, String mediaType) throws Exception {
        return request(body == null ? "GET" : "POST", path, body, mediaType, DEFAULT_TIMEOUT);
    }

    /** One API call; {@code readTimeout} is in milliseconds. Fails at once on an interrupted thread. */
    private String request(String method, String path, byte[] body, String mediaType, int readTimeout)
            throws Exception {
        Thread thread = Thread.currentThread();
        if (thread.isInterrupted()) throw new InterruptedIOException(I18n.t("Cancelled."));
        HttpURLConnection connection = (HttpURLConnection) new URL(origin + path).openConnection();
        OPEN.put(thread, connection);
        connection.setConnectTimeout(3000);
        connection.setReadTimeout(readTimeout);
        connection.setInstanceFollowRedirects(false);
        connection.setRequestProperty("Authorization", "Bearer " + token);
        // Error details (problem+json) come back in the app's language.
        connection.setRequestProperty("Accept-Language", I18n.acceptLanguage());
        try {
            connection.setRequestMethod(method);
            if (body != null) {
                connection.setDoOutput(true);
                connection.setRequestProperty("Content-Type", mediaType);
                connection.setFixedLengthStreamingMode(body.length);
                try (var output = connection.getOutputStream()) {
                    output.write(body);
                }
            }
            int status = connection.getResponseCode();
            boolean success = status >= 200 && status < 300;
            String response;
            try (InputStream input = success ? connection.getInputStream() : connection.getErrorStream()) {
                response = input == null ? "" : new String(read(input, 16 * 1024 * 1024), StandardCharsets.UTF_8);
            }
            if (!success) {
                String message = I18n.f("Seedpipe returned HTTP %d", status);
                try {
                    message = new JSONObject(response).optString("detail", message);
                } catch (org.json.JSONException ignored) {
                    // The server can return an empty response.
                }
                throw new IOException(message);
            }
            return response;
        } finally {
            OPEN.remove(thread, connection);
            connection.disconnect();
        }
    }

    private static byte[] read(InputStream input, int limit) throws IOException {
        var output = new ByteArrayOutputStream();
        var buffer = new byte[8192];
        for (int count; (count = input.read(buffer)) != -1;) {
            if (count > limit - output.size()) throw new IOException(I18n.t("The torrent or response is too large"));
            output.write(buffer, 0, count);
        }
        return output.toByteArray();
    }
}
