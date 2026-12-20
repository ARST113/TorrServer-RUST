package io.seedpipe.tv;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.os.Handler;
import android.os.SystemClock;
import android.util.Log;
import android.util.LruCache;
import android.widget.ImageView;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.HashMap;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/**
 * Loads poster images into views off the main thread. Cleartext is blocked except to the local
 * engine, so an http poster is fetched over https at the same address (most image hosts serve
 * both); one reachable only over plain http stays a tinted tile. TMDB posters come from a mirror
 * where TMDB is blocked ({@link PosterHosts}). Images are decoded close to the
 * view size as RGB_565 and kept in a byte-bounded LRU cache, and on disk as small JPEGs in a
 * bounded {@link PosterCache}, so a restart does not fetch them again; two worker threads at most,
 * which exit when idle. A failed load is retried with backoff. A view only receives the image it
 * last asked for, and {@link #cancel} drops queued work for views that were discarded.
 */
final class PosterLoader {
    private static final String TAG = "Seedpipe";
    private static final int CACHE_BYTES = 8 * 1024 * 1024;
    private static final int MAX_DOWNLOAD = 4 * 1024 * 1024;
    private static final int MAX_FAILED = 64;
    /** The disk cache's bound: a poster thumbnail is 10-50 KB as JPEG. */
    private static final long DISK_BYTES = 8 * 1024 * 1024;
    /** The first retry after a failed load; each further failure doubles it, up to {@link #RETRY_MAX_MS}. */
    private static final long RETRY_MS = 60_000;
    private static final long RETRY_MAX_MS = 15 * 60_000;
    private final Handler main;
    private final LruCache<String, Bitmap> cache = new LruCache<>(CACHE_BYTES) {
        @Override protected int sizeOf(String key, Bitmap value) {
            return value.getByteCount();
        }
    };
    private final ThreadPoolExecutor pool = new ThreadPoolExecutor(2, 2, 10, TimeUnit.SECONDS,
            new LinkedBlockingQueue<>(), work -> {
                Thread thread = new Thread(work, "seedpipe-poster");
                thread.setPriority(Thread.MIN_PRIORITY);
                return thread;
            });
    /**
     * URLs that failed to load, with when to try again; main thread only. A broken poster is not
     * fetched every refresh, but one that failed in a network blip (say, before Wi-Fi came back
     * after standby) loads once the backoff ends.
     */
    private final HashMap<String, Failure> failed = new HashMap<>();

    private static final class Failure {
        int count;
        long retryAt;
    }
    private volatile int generation;
    private final PosterCache disk;
    private final PosterHosts hosts;

    /** {@code cacheDir}: the app's cache directory, which Android may clear when space runs low. */
    PosterLoader(Handler main, File cacheDir) {
        this.main = main;
        this.disk = new PosterCache(new File(cacheDir, "posters"), DISK_BYTES);
        this.hosts = new PosterHosts(new File(cacheDir, "tmdb-blocked"));
        pool.allowCoreThreadTimeOut(true);
    }

    /** The address the launcher should load {@code url} from, or null for one that cannot load. */
    String shownUrl(String url) {
        return hosts.shown(url);
    }

    /** Shows the poster at {@code url} (http or https) in {@code target}, sized for width x height px. */
    void load(ImageView target, String url, int width, int height) {
        String source = PosterHosts.https(url);
        if (source == null) return;
        String key = source + '@' + width + 'x' + height;
        target.setTag(key);
        Bitmap hit = cache.get(key);
        if (hit != null) {
            target.setImageBitmap(hit);
            return;
        }
        Failure failure = failed.get(source);
        if (failure != null) {
            long wait = failure.retryAt - SystemClock.uptimeMillis();
            if (wait > 0) {
                retryLater(target, url, width, height, key, wait);
                return;
            }
        }
        int ticket = generation;
        try {
            pool.execute(() -> {
                if (ticket != generation) return;
                Bitmap image = cached(key);
                if (image == null) {
                    image = fetchAny(source, width, height);
                    if (image != null) store(key, image);
                }
                Bitmap loaded = image;
                main.post(() -> {
                    if (loaded == null) {
                        Failure last = failed.get(source);
                        if (last == null) {
                            if (failed.size() >= MAX_FAILED) failed.clear();
                            last = new Failure();
                            failed.put(source, last);
                        }
                        long delay = Math.min(RETRY_MAX_MS, RETRY_MS << Math.min(4, last.count));
                        last.count++;
                        last.retryAt = SystemClock.uptimeMillis() + delay;
                        retryLater(target, url, width, height, key, delay);
                        return;
                    }
                    failed.remove(source);
                    cache.put(key, loaded);
                    if (key.equals(target.getTag()) && target.isAttachedToWindow()) target.setImageBitmap(loaded);
                });
            });
        } catch (RejectedExecutionException closed) {
            // Shutting down.
        }
    }

    /** Loads again after {@code delay} ms if {@code target} still waits for this poster then. */
    private void retryLater(ImageView target, String url, int width, int height, String key, long delay) {
        main.postDelayed(() -> {
            if (key.equals(target.getTag()) && target.isAttachedToWindow() && target.getDrawable() == null) {
                load(target, url, width, height);
            }
        }, delay);
    }

    /** Forgets queued loads; call before discarding the views that asked for them. */
    void cancel() {
        generation++;
        pool.getQueue().clear();
    }

    void clear() {
        cache.evictAll();
        failed.clear();
    }

    void shutdown() {
        cancel();
        pool.shutdownNow();
        cache.evictAll();
    }

    /** The thumbnail stored on disk for {@code key}, or null. */
    private Bitmap cached(String key) {
        byte[] data = disk.get(key);
        if (data == null) return null;
        try {
            var options = new BitmapFactory.Options();
            options.inPreferredConfig = Bitmap.Config.RGB_565;
            return BitmapFactory.decodeByteArray(data, 0, data.length, options);
        } catch (RuntimeException | OutOfMemoryError error) {
            Log.w(TAG, "Cached poster unreadable", error);
            return null;
        }
    }

    /** Keeps the scaled thumbnail on disk (a JPEG of a few tens of KB). Best effort. */
    private void store(String key, Bitmap image) {
        var out = new ByteArrayOutputStream(32 * 1024);
        try {
            if (image.compress(Bitmap.CompressFormat.JPEG, 85, out)) disk.put(key, out.toByteArray());
        } catch (RuntimeException error) {
            Log.w(TAG, "Poster not cached", error);
        }
    }

    /** Fetches {@code source} from the first of its {@link PosterHosts} that has it, or null. */
    private Bitmap fetchAny(String source, int width, int height) {
        String[] addresses = hosts.order(source, System.currentTimeMillis());
        for (int i = 0; i < addresses.length; i++) {
            boolean last = i == addresses.length - 1;
            Bitmap image = fetch(addresses[i], width, height, last ? 10000 : 5000);
            if (image != null) {
                hosts.loaded(source, addresses[i], i, System.currentTimeMillis());
                return image;
            }
            if (Thread.currentThread().isInterrupted()) return null;
        }
        return null;
    }

    private static Bitmap fetch(String url, int width, int height, int readTimeout) {
        HttpURLConnection connection = null;
        try {
            connection = (HttpURLConnection) new URL(url).openConnection();
            connection.setConnectTimeout(5000);
            connection.setReadTimeout(readTimeout);
            connection.setRequestProperty("Accept", "image/*");
            if (connection.getResponseCode() / 100 != 2) return null;
            if (connection.getContentLengthLong() > MAX_DOWNLOAD) return null;
            byte[] data;
            try (InputStream input = connection.getInputStream()) {
                data = read(input);
            }
            var options = new BitmapFactory.Options();
            options.inJustDecodeBounds = true;
            BitmapFactory.decodeByteArray(data, 0, data.length, options);
            if (options.outWidth <= 0 || options.outHeight <= 0) return null;
            int sample = 1;
            while (options.outWidth / (sample * 2) >= width && options.outHeight / (sample * 2) >= height) sample *= 2;
            options = new BitmapFactory.Options();
            options.inSampleSize = sample;
            options.inPreferredConfig = Bitmap.Config.RGB_565;
            Bitmap image = BitmapFactory.decodeByteArray(data, 0, data.length, options);
            if (image == null) return null;
            // Scale down to just cover the view (it crops to fill).
            float scale = Math.max((float) width / image.getWidth(), (float) height / image.getHeight());
            if (scale < 0.8f) {
                Bitmap scaled = Bitmap.createScaledBitmap(image, Math.max(1, Math.round(image.getWidth() * scale)),
                        Math.max(1, Math.round(image.getHeight() * scale)), true);
                if (scaled != image) image.recycle();
                image = scaled;
            }
            return image;
        } catch (IOException | RuntimeException | OutOfMemoryError error) {
            Log.w(TAG, "Poster load failed", error);
            return null;
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private static byte[] read(InputStream input) throws IOException {
        var output = new ByteArrayOutputStream(64 * 1024);
        var buffer = new byte[8192];
        for (int count; (count = input.read(buffer)) != -1;) {
            if (count > MAX_DOWNLOAD - output.size()) throw new IOException("Poster too large");
            output.write(buffer, 0, count);
        }
        return output.toByteArray();
    }
}
