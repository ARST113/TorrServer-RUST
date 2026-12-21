package io.seedpipe.tv;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Lampa on this TV opens {@code seedpipe://connect} after asking the engine for access: shows the
 * question over it ({@link AccessPrompt}) and returns to it. With the engine stopped it only
 * starts it and returns at once, since Lampa's page asks nothing while it is covered.
 *
 * <p>Any local app can open this. It gains nothing by that: the request comes from the engine,
 * never from the intent, and the viewer answers it.
 */
public final class ConnectActivity extends Activity {
    /** How long an engine that is just starting may take to answer. */
    private static final int WAIT_STEPS = 30;
    private static final long WAIT_STEP_MS = 200;
    private boolean asked;
    private Thread worker;
    private AlertDialog dialog;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        // Recreated: the request may be answered by now, so look again.
        asked = false;
    }

    @Override protected void onResume() {
        super.onResume();
        if (asked) return;
        asked = true;
        Intent intent = getIntent();
        if (!Intent.ACTION_VIEW.equals(intent.getAction()) || !"seedpipe://connect".equals(intent.getDataString())) {
            finish();
            return;
        }
        if (!SeedpipeService.running()) {
            try {
                startForegroundService(new Intent(this, SeedpipeService.class));
            } catch (IllegalStateException | SecurityException refused) {
                // Lampa will offer a manual start if the engine stays unreachable.
                Log.w("Seedpipe", "Start from a local app refused", refused);
            }
            finish();
            return;
        }
        worker = new Thread(this::look, "access-look");
        worker.start();
    }

    /** Finds the request to ask about, waiting for an engine that is just starting. */
    private void look() {
        SeedpipeApi client = null;
        JSONObject found = null;
        try {
            for (int step = 0; step < WAIT_STEPS && (client = SeedpipeService.api) == null; step++) {
                Thread.sleep(WAIT_STEP_MS);
            }
            if (client != null) found = newestLocal(client.accessRequests());
        } catch (InterruptedException stopped) {
            return;
        } catch (Exception error) {
            Log.w("Seedpipe", "Access requests not read", error);
        }
        SeedpipeApi api = client;
        JSONObject request = found;
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            if (request == null) finish();
            else dialog = AccessPrompt.show(this, api, request, this::finish);
        });
    }

    /** The last request made on this TV: the one Lampa has just made. */
    private static JSONObject newestLocal(JSONArray requests) {
        for (int i = requests.length() - 1; i >= 0; i--) {
            JSONObject request = requests.optJSONObject(i);
            if (request != null && request.optBoolean("local")) return request;
        }
        return null;
    }

    @Override protected void onStop() {
        super.onStop();
        // Left without an answer: the request still shows in the app until it expires.
        if (worker != null) worker.interrupt();
        if (dialog != null) dialog.dismiss();
        finish();
    }
}
