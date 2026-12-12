package io.seedpipe.tv;

import android.app.Activity;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

/**
 * Android 13+ (API 33) only: routes Back to the app through {@link OnBackInvokedDispatcher}
 * while it has something of its own to close. With targetSdk 36 and later (and on Android 13 and 14 with
 * {@code enableOnBackInvokedCallback}) the system no longer calls {@code onBackPressed}; with no
 * callback registered it leaves the app itself (with the predictive back animation). Kept apart
 * from the activity so older versions never load these classes.
 */
final class BackDispatch {
    private final Activity activity;
    private final OnBackInvokedCallback callback;
    private boolean registered;

    BackDispatch(Activity activity, Runnable back) {
        this.activity = activity;
        this.callback = back::run;
    }

    /** Registers the callback while {@code wanted}, so the system handles Back otherwise. */
    void set(boolean wanted) {
        if (wanted == registered) return;
        OnBackInvokedDispatcher dispatcher = activity.getOnBackInvokedDispatcher();
        if (wanted) dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
        else dispatcher.unregisterOnBackInvokedCallback(callback);
        registered = wanted;
    }
}
