package io.seedpipe.tv;

import android.accessibilityservice.AccessibilityService;
import android.content.Context;
import android.content.Intent;
import android.provider.Settings;
import android.util.Log;
import android.view.accessibility.AccessibilityEvent;

/**
 * Keeps Seedpipe running on TVs whose firmware closes background apps even while their
 * foreground service runs (TCL's Safety Guard, "tguard-kill" in Settings > About > Recent
 * stops): Android itself holds an enabled accessibility service and starts it again after the
 * process died, and such cleaners are reported to leave those apps alone. It asks for no events
 * and cannot read the screen (res/xml/keep_alive.xml); all it does is start the engine when
 * Android brings the process back. Off until the viewer turns Seedpipe on in the TV's
 * accessibility settings (Settings > Phone and service > Keep running in the background).
 */
public final class KeepAliveService extends AccessibilityService {
    /** Whether the viewer turned it on in the TV's accessibility settings. */
    static boolean enabled(Context context) {
        String services = Settings.Secure.getString(context.getContentResolver(), Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
        return services != null && services.contains(context.getPackageName() + "/");
    }

    @Override protected void onServiceConnected() {
        // Android bound it: at the viewer's switch (the engine already runs), in a new process
        // after the old one died, or at boot.
        if (SeedpipeService.running() || !SeedpipeService.keepAliveMayStart(this)) return;
        try {
            startForegroundService(new Intent(this, SeedpipeService.class).setAction(SeedpipeService.KEEP_ALIVE));
        } catch (IllegalStateException | SecurityException refused) {
            Log.w("Seedpipe", "Start by the keep-alive service refused", refused);
        }
    }

    @Override public void onAccessibilityEvent(AccessibilityEvent event) {}

    @Override public void onInterrupt() {}
}
