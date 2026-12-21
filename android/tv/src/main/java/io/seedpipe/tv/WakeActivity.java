package io.seedpipe.tv;

import android.app.Activity;
import android.content.Intent;
import android.util.Log;

/** Briefly resume over Lampa so Android allows the foreground start, then return to it. */
public final class WakeActivity extends Activity {
    @Override protected void onResume() {
        super.onResume();
        Intent request = getIntent();
        // Any local app can send this intent. Never forward its data or extras to the service.
        if (Intent.ACTION_VIEW.equals(request.getAction()) && "seedpipe://start".equals(request.getDataString())
                && getSharedPreferences("engine", MODE_PRIVATE).getBoolean(SeedpipeService.WEB_APPS, false)) {
            try {
                startForegroundService(new Intent(this, SeedpipeService.class));
            } catch (IllegalStateException | SecurityException refused) {
                // Lampa will offer a manual start if the engine stays unreachable.
                Log.w("Seedpipe", "Start from a local app refused", refused);
            }
        }
        finish();
    }
}
