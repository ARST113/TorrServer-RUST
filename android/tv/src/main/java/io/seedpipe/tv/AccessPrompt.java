package io.seedpipe.tv;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.DialogInterface;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.Button;
import android.widget.Toast;
import org.json.JSONObject;

/**
 * The question whether an app such as Lampa may use Seedpipe: one press gives it the token, so
 * nobody types it with a remote. {@link ConnectActivity} asks it over the app on this TV, and
 * {@link LibraryActivity} while Seedpipe is on screen.
 */
final class AccessPrompt {
    private AccessPrompt() {}

    /** Buttons ignore presses this long: another app chose the moment, and OK may be on its way. */
    private static final long GUARD_MS = 1000;

    /** Asks about {@code request} ({@link SeedpipeApi#accessRequests}); {@code done} runs once it is gone. */
    static AlertDialog show(Activity activity, SeedpipeApi client, JSONObject request, Runnable done) {
        String id = request.optString("id");
        boolean opensNetwork = request.optBoolean("opens_network");
        String from = request.optBoolean("local") ? I18n.t("this device") : text(request, "address");
        String origin = text(request, "origin");
        if (!origin.isEmpty()) from = from.isEmpty() ? origin : from + ", " + origin;
        StringBuilder message = new StringBuilder(I18n.f("Number: %s", text(request, "code"))).append('\n')
                .append(I18n.f("From: %s", from)).append("\n\n")
                .append(I18n.t("Allow it only if you asked for it and the app shows the same number."
                        + " It can then manage torrents and settings."));
        if (opensNetwork) {
            message.append("\n\n").append(I18n.t("This also turns on Control from network: any device on this network"
                    + " that has the token can then manage Seedpipe. The token travels unencrypted, so allow it only"
                    + " on a network you trust."));
        }
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle(I18n.f("Allow “%s” to use Seedpipe?", text(request, "name")))
                .setMessage(message)
                .setNegativeButton(I18n.t("Don't allow"), (ignored, which) -> answer(activity, client, id, false, false))
                .setPositiveButton(I18n.t("Allow"), (ignored, which) -> answer(activity, client, id, true, opensNetwork))
                .create();
        dialog.setOnDismissListener(ignored -> done.run());
        dialog.show();
        Button allow = dialog.getButton(DialogInterface.BUTTON_POSITIVE);
        Button deny = dialog.getButton(DialogInterface.BUTTON_NEGATIVE);
        // Nor a press through a window another app drew over this one.
        allow.setFilterTouchesWhenObscured(true);
        allow.setEnabled(false);
        deny.setEnabled(false);
        new Handler(Looper.getMainLooper()).postDelayed(() -> {
            allow.setEnabled(true);
            deny.setEnabled(true);
            allow.requestFocus();
        }, GUARD_MS);
        return dialog;
    }

    private static String text(JSONObject request, String key) {
        return request.isNull(key) ? "" : request.optString(key);
    }

    /**
     * Sends the answer, then saves what it turned on, and says so when that was control from the
     * network, as the console and the CLI do.
     */
    private static void answer(Activity activity, SeedpipeApi client, String id, boolean allow,
            boolean opensNetwork) {
        var context = activity.getApplicationContext();
        new Thread(() -> {
            try {
                client.answerAccess(id, allow);
                SeedpipeService.keepOpened(context);
                if (opensNetwork) {
                    new Handler(Looper.getMainLooper()).post(() -> Toast.makeText(context,
                            I18n.t("Access allowed. Control from network is on now."), Toast.LENGTH_LONG).show());
                }
            } catch (Exception error) {
                Log.w("Seedpipe", "Access request not answered", error);
                String reason = error.getMessage();
                new Handler(Looper.getMainLooper()).post(() -> Toast.makeText(context,
                        reason == null ? I18n.t("Could not answer the request.") : reason, Toast.LENGTH_LONG).show());
            }
        }, "access-answer").start();
    }
}
