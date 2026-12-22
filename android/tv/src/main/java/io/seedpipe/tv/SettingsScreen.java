package io.seedpipe.tv;

import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.text.InputType;
import android.text.TextUtils;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.ByteArrayOutputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.net.ConnectException;
import java.nio.charset.StandardCharsets;
import java.util.List;
import org.json.JSONObject;

/**
 * The Settings screen: one focusable row per engine setting. Rows open a choice dialog or
 * toggle in place; nothing is saved until "Save and restart". A missing key means "default".
 */
final class SettingsScreen {
    /** Ends every Settings note for a value the engine runs only after a restart. */
    private final String restartNote = " · " + I18n.t("restart to apply");
    /**
     * Grow the cache while downloading: the engine's cache burst, its most total cache in MiB, 0
     * off. On by default; how far it may grow also depends on the TV's free memory
     * ({@link CacheBurst}), which the service checks while it runs.
     */
    private static final String CACHE_BURST = "cache_burst_mib";
    /** Download limit in KiB/s, 0 for none: applies at once, like {@link #UPLOAD_LIMIT}. */
    private static final String DOWNLOAD_LIMIT = "download_limit_kib";
    private static final String UPLOAD_LIMIT = "upload_limit_kib";
    /**
     * The engine's settings on this screen. All but the rate limits are only read when the engine
     * starts; the rate limits are saved and applied as soon as one is chosen. Not
     * {@link #UPDATE_CHECK}, which applies at once from About; a save without it keeps the saved value.
     */
    static final String[] SETTING_KEYS = {"cache_mib", CACHE_BURST, "peers", "bt_port", "stall_timeout_secs", "dht", "public_trackers", "upnp", "natpmp",
            DOWNLOAD_LIMIT, UPLOAD_LIMIT};
    /** The rate limit choices besides Off, in KiB/s. */
    private static final int[] DOWNLOAD_CHOICES = {512, 1024, 2048, 5120, 10240, 25600};
    private static final int[] UPLOAD_CHOICES = {64, 128, 256, 512, 1024, 2048};
    /** Settings > About > Check automatically: the engine's daily check for a newer release. */
    private static final String UPDATE_CHECK = "update_check";
    private final LibraryActivity app;
    final JSONObject saved;
    final JSONObject defaults;
    final JSONObject running;
    /** The most this device allows of a setting (cache_mib, peers): the engine starts with no more. */
    final JSONObject limits;
    final JSONObject draft;
    /** Why the BitTorrent port could not be bound, or null. The engine then listens on running.bt_port, or on none (0). */
    final String btPortError;
    /** The BitTorrent port the engine could not bind, or 0. */
    final int btPortFailed;
    /** Whether the engine checks for updates now: {@link #UPDATE_CHECK} applies at once. */
    private boolean updateCheck;

    SettingsScreen(LibraryActivity app, JSONObject state, JSONObject carried) {
        this.app = app;
        saved = LibraryActivity.orEmpty(state.optJSONObject("saved"));
        defaults = LibraryActivity.orEmpty(state.optJSONObject("defaults"));
        running = LibraryActivity.orEmpty(state.optJSONObject("running"));
        limits = LibraryActivity.orEmpty(state.optJSONObject("limits"));
        btPortError = state.isNull("bt_port_error") ? null : state.optString("bt_port_error");
        btPortFailed = state.optInt("bt_port_failed", 0);
        updateCheck = running.optBoolean(UPDATE_CHECK, defaults.optBoolean(UPDATE_CHECK, true));
        draft = new JSONObject();
        for (String key : SETTING_KEYS) if (!saved.isNull(key)) LibraryActivity.copy(saved, draft, key);
        // Reopened after a restart that did not save these (Web console, Control from
        // network): the edits made before it stay unsaved, not lost.
        if (carried != null) apply(carried, draft);
    }

    /** Stable across changes to the language, row labels and layout. */
    String focusedKey() {
        View focused = app.settings.findFocus();
        return focused != null && focused.getTag() instanceof String key ? key : null;
    }

    /** Rebuild the screen; focus the row for `focusKey`, or the first row. */
    void render(String focusKey) {
        // A touch screen focuses nothing, so the page would start at the top again after every
        // change: keep where it was scrolled (a remote's focus brings its row into view itself).
        View old = app.settings.getChildCount() > 0 ? app.settings.getChildAt(0) : null;
        int scrolled = old == null || !app.settings.isInTouchMode() ? 0 : old.getScrollY();
        app.settings.removeAllViews();
        ScrollView scroll = new ScrollView(app);
        scroll.setFocusable(false);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.setClipToPadding(false);
        scroll.setVerticalFadingEdgeEnabled(true);
        scroll.setFadingEdgeLength(app.dp(40));
        LinearLayout page = app.column();
        page.setClipChildren(false);
        page.setPadding(app.dp(56), app.dp(27), app.dp(56), app.dp(36));
        page.addView(LibraryActivity.caps(app.label(I18n.t("Settings"), 15, LibraryActivity.ACCENT_SOFT)));
        page.addView(LibraryActivity.bold(app.label(I18n.t("Playback"), 32, LibraryActivity.TEXT)), LibraryActivity.margins(-1, -2, 0, app.dp(6), 0, app.dp(14)));
        String current = app.preferredPlayerName();
        View player = actionRow("player", I18n.t("Video player"), I18n.t("Which app opens videos. Ask every time shows a list when you press Play."),
                current, this::choosePreferredPlayer);
        page.addView(player, LibraryActivity.margins(-1, app.dp(76), 0, 0, 0, 0));
        View prebuffer = actionRow("prebuffer", I18n.t("Buffer before play"),
                I18n.t("How much video to load before the player opens. Auto waits just long enough for your connection: a few seconds when it is fast, longer when it is slow. Off starts at once but may pause early."),
                BufferChoice.label(app.prebufferSetting()), this::choosePrebuffer);
        page.addView(prebuffer, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        page.addView(LibraryActivity.bold(app.label(I18n.t("Library"), 32, LibraryActivity.TEXT)), LibraryActivity.margins(-1, -2, 0, app.dp(28), 0, app.dp(14)));
        boolean asksCategory = app.asksCategory();
        View category = actionRow(LibraryActivity.ASK_CATEGORY, I18n.t("Ask for a category"),
                I18n.t("Ask what a torrent is after you add it. Off adds it without a category."),
                I18n.t(asksCategory ? "On" : "Off"), () -> {
                    app.setAsksCategory(!asksCategory);
                    render(LibraryActivity.ASK_CATEGORY);
                });
        page.addView(category, LibraryActivity.margins(-1, app.dp(76), 0, 0, 0, 0));
        page.addView(LibraryActivity.bold(app.label(I18n.t("Streaming engine"), 32, LibraryActivity.TEXT)), LibraryActivity.margins(-1, -2, 0, app.dp(28), 0, 0));
        TextView intro = app.label(I18n.t("These apply when the engine restarts. Playback stops for a few seconds while it does."), 17, LibraryActivity.SOFT);
        page.addView(intro, LibraryActivity.margins(-1, -2, 0, app.dp(6), 0, app.dp(14)));

        View last = null;
        for (String key : SETTING_KEYS) {
            View row = row(key);
            last = row;
            page.addView(row, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
            if (key.equals("bt_port") && btPortError != null) {
                page.addView(app.label(notListening(), 15, LibraryActivity.WARNING_SOFT), LibraryActivity.margins(-1, -2, app.dp(20), app.dp(6), app.dp(20), app.dp(4)));
            }
        }

        LinearLayout actions = new LinearLayout(app);
        actions.setClipChildren(false);
        actions.setPadding(0, app.dp(4), 0, app.dp(4));
        Button save = app.button(I18n.t("Save and restart"), LibraryActivity.PRIMARY, this::save);
        save.setTag("actions");
        actions.addView(save, LibraryActivity.margins(-2, app.dp(48), 0, 0, app.dp(12), 0));
        Button reset = app.button(I18n.t("Reset to defaults"), LibraryActivity.SECONDARY, this::reset);
        reset.setTag("reset");
        actions.addView(reset, LibraryActivity.margins(-2, app.dp(48), 0, 0, app.dp(12), 0));
        Button cancel = app.button(I18n.t("Cancel"), LibraryActivity.SECONDARY, app::showHome);
        cancel.setTag("cancel");
        actions.addView(cancel, new LinearLayout.LayoutParams(-2, app.dp(48)));
        page.addView(actions, LibraryActivity.margins(-1, -2, 0, app.dp(18), 0, 0));
        // Down from the last row lands on the primary action, not the button nearest its centre.
        LibraryActivity.linkVertically(last, save, actions);

        page.addView(LibraryActivity.bold(app.label(I18n.t("Phone and service"), 32, LibraryActivity.TEXT)), LibraryActivity.margins(-1, -2, 0, app.dp(28), 0, app.dp(14)));
        var engine = app.getSharedPreferences("engine", Context.MODE_PRIVATE);
        boolean webConsole = engine.getBoolean(SeedpipeService.WEB_CONSOLE, true);
        View console = actionRow(SeedpipeService.WEB_CONSOLE, I18n.t("Web console"),
                I18n.t("The phone and browser console the Phone button opens. Off leaves the API and playback."),
                I18n.t(webConsole ? "On" : "Off"), () -> confirmSurface(SeedpipeService.WEB_CONSOLE, !webConsole));
        page.addView(console, LibraryActivity.margins(-1, app.dp(76), 0, 0, 0, 0));
        boolean lanControl = engine.getBoolean(SeedpipeService.LAN_CONTROL, false);
        shownLanControl = lanControl;
        View network = actionRow(SeedpipeService.LAN_CONTROL, I18n.t("Control from network"),
                I18n.t("Other devices may use the Seedpipe API with the sign-in code, sent unencrypted."),
                I18n.t(lanControl ? "On" : "Off"), () -> confirmSurface(SeedpipeService.LAN_CONTROL, !lanControl));
        page.addView(network, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        boolean webApps = engine.getBoolean(SeedpipeService.WEB_APPS, false);
        shownWebApps = webApps;
        View apps = actionRow(SeedpipeService.WEB_APPS, I18n.t("Web apps"),
                I18n.t("Apps you allowed, such as Lampa, may use Seedpipe. Turns on by itself when you allow one."),
                I18n.t(webApps ? "On" : "Off"), () -> confirmSurface(SeedpipeService.WEB_APPS, !webApps));
        page.addView(apps, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        boolean dlna = engine.getBoolean(SeedpipeService.DLNA, false);
        View tvs = actionRow(SeedpipeService.DLNA, I18n.t("DLNA for smart TVs"),
                I18n.t("Smart TVs and players on this network can browse and play the library, without a sign-in."),
                I18n.t(dlna ? "On" : "Off"), () -> confirmSurface(SeedpipeService.DLNA, !dlna));
        page.addView(tvs, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        View https = actionRow("https", I18n.t("Network access"),
                I18n.t("HTTPS, certificates and allowed web origins for web apps."),
                "", () -> app.request(I18n.t("Loading network settings…"),
                        () -> LibraryActivity.api().networkAccess(),
                        state -> new NetworkAccessDialog(app, state).show()));
        page.addView(https, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        boolean onBoot = SeedpipeService.startsOnBoot(engine);
        View boot = actionRow(SeedpipeService.START_ON_BOOT, I18n.t("Start with the device"),
                I18n.t("Start Seedpipe when the device turns on, so phones reach it without opening the app first."),
                I18n.t(onBoot ? "On" : "Off"), () -> {
                    // Read at the next boot only: no restart.
                    engine.edit().putBoolean(SeedpipeService.START_ON_BOOT, !onBoot).apply();
                    render(SeedpipeService.START_ON_BOOT);
                });
        page.addView(boot, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        keptAlive = KeepAliveService.enabled(app);
        View keepAlive = actionRow(KEEP_ALIVE, I18n.t("Keep running in the background"),
                I18n.t("For devices that close Seedpipe while another app is on screen."),
                I18n.t(keptAlive ? "On" : "Off"), this::confirmKeepAlive);
        page.addView(keepAlive, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        View code = actionRow("token", I18n.t("New sign-in code"),
                I18n.t("Replaces the management token. Phones and browsers signed in now must sign in again."),
                "", this::confirmNewSignInCode);
        page.addView(code, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        View stop = actionRow("stop", I18n.t("Stop Seedpipe"),
                I18n.t("Stops the engine and the phone console on this device and closes the app. Opening Seedpipe starts it again."),
                "", this::confirmStop);
        page.addView(stop, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));

        page.addView(LibraryActivity.bold(app.label(I18n.t("About"), 32, LibraryActivity.TEXT)), LibraryActivity.margins(-1, -2, 0, app.dp(28), 0, app.dp(14)));
        // Focusable though it does nothing, so the D-pad reaches it and TalkBack reads it.
        page.addView(actionRow("version", I18n.t("Version"), I18n.t("Include it when you report a problem."), version(), () -> {}),
                LibraryActivity.margins(-1, app.dp(76), 0, 0, 0, 0));
        String available = app.updates.available();
        View check = actionRow("check", I18n.t("Check for updates"),
                Updater.canInstall(app)
                        ? I18n.t("Looks for a newer Seedpipe on GitHub and installs it once you confirm.")
                        : I18n.t("Looks for a newer Seedpipe on GitHub and names the file to install."),
                available == null ? "" : I18n.f("%s available", available), app.updates::checkNow);
        page.addView(check, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        View autoCheck = actionRow(UPDATE_CHECK, I18n.t("Check automatically"),
                I18n.t("Once a day, ask GitHub for a newer Seedpipe and offer it here and in the phone console. On by default."),
                I18n.t(updateCheck ? "On" : "Off"), () -> saveUpdateCheck(!updateCheck));
        page.addView(autoCheck, LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        page.addView(actionRow("stops", I18n.t("Recent stops"), I18n.t("When and why Seedpipe last stopped. Include it when you report a problem."), "", this::showStops),
                LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        page.addView(actionRow("licenses", I18n.t("Open-source licenses"), I18n.t("Seedpipe's license and the notices for the code it includes."), "", this::showLicenses),
                LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        page.addView(actionRow("privacy", I18n.t("Privacy"), I18n.t("What stays on this device and what others can see."), "", this::showPrivacy),
                LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));
        page.addView(actionRow("donate", I18n.t("Donate"), I18n.t("Seedpipe is free. Donations pay for development time and test devices."), "", app::showDonate),
                LibraryActivity.margins(-1, app.dp(76), 0, app.dp(8), 0, 0));

        scroll.addView(page, new FrameLayout.LayoutParams(-1, -2));
        app.settings.addView(scroll, new FrameLayout.LayoutParams(-1, -1));
        if (scrolled > 0) scroll.post(() -> scroll.scrollTo(0, scrolled));
        View target = focusKey == null ? null : page.findViewWithTag(focusKey);
        (target != null ? target : player).requestFocus();
    }

    private View row(String key) {
        LinearLayout row = new LinearLayout(app);
        row.setTag(key);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(app.dp(20), 0, app.dp(20), 0);
        row.setFocusable(true);
        row.setClickable(true);
        row.setBackground(app.states(LibraryActivity.SURFACE, LibraryActivity.SURFACE_FOCUSED, 12, false));
        LinearLayout texts = app.column();
        texts.addView(LibraryActivity.bold(app.label(title(key), 18, LibraryActivity.TEXT)));
        TextView hint = app.label(hint(key), 15, LibraryActivity.MUTED);
        hint.setSingleLine(true);
        hint.setEllipsize(TextUtils.TruncateAt.END);
        texts.addView(hint, LibraryActivity.margins(-1, -2, 0, app.dp(2), 0, 0));
        row.addView(texts, new LinearLayout.LayoutParams(0, -2, 1));
        LinearLayout values = app.column();
        values.setGravity(Gravity.END);
        TextView value = LibraryActivity.bold(app.label(valueText(key), 18, LibraryActivity.TEXT));
        value.setGravity(Gravity.END);
        values.addView(value);
        String pending = pendingText(key);
        if (pending != null) {
            TextView note = app.label(pending, 14, LibraryActivity.WARNING_SOFT);
            note.setGravity(Gravity.END);
            values.addView(note, LibraryActivity.margins(-2, -2, 0, app.dp(2), 0, 0));
        }
        row.addView(values, LibraryActivity.margins(-2, -2, app.dp(16), 0, 0, 0));
        row.setContentDescription(title(key) + ", " + valueText(key) + (pending == null ? "" : ", " + pending));
        row.setOnFocusChangeListener((view, focused) -> app.lift(view, focused));
        row.setOnClickListener(view -> { if (!app.busy) edit(key); });
        return row;
    }

    /** A row that applies at once (no engine restart): a title, a hint and the current value. */
    private View actionRow(String key, String name, String hintText, String current, Runnable action) {
        LinearLayout row = new LinearLayout(app);
        row.setTag(key);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(app.dp(20), 0, app.dp(20), 0);
        row.setFocusable(true);
        row.setClickable(true);
        row.setBackground(app.states(LibraryActivity.SURFACE, LibraryActivity.SURFACE_FOCUSED, 12, false));
        LinearLayout texts = app.column();
        texts.addView(LibraryActivity.bold(app.label(name, 18, LibraryActivity.TEXT)));
        TextView hint = app.label(hintText, 15, LibraryActivity.MUTED);
        hint.setSingleLine(true);
        hint.setEllipsize(TextUtils.TruncateAt.END);
        texts.addView(hint, LibraryActivity.margins(-1, -2, 0, app.dp(2), 0, 0));
        row.addView(texts, new LinearLayout.LayoutParams(0, -2, 1));
        if (!current.isEmpty()) row.addView(LibraryActivity.bold(app.label(current, 18, LibraryActivity.TEXT)), LibraryActivity.margins(-2, -2, app.dp(16), 0, 0, 0));
        row.setContentDescription(current.isEmpty() ? name + ". " + hintText : name + ", " + current);
        row.setOnFocusChangeListener((view, focused) -> app.lift(view, focused));
        row.setOnClickListener(view -> { if (!app.busy) action.run(); });
        return row;
    }

    /** Auto, Off or seconds buffered before the player opens: applies to the next Play, no restart. */
    private void choosePrebuffer() {
        String[] items = new String[BufferChoice.CHOICES.length];
        int current = app.prebufferSetting(), checked = -1;
        for (int i = 0; i < items.length; i++) {
            items[i] = BufferChoice.choiceLabel(BufferChoice.CHOICES[i]);
            if (BufferChoice.CHOICES[i] == current) checked = i;
        }
        new AlertDialog.Builder(app).setTitle(I18n.t("Buffer before play"))
                .setSingleChoiceItems(items, checked, (dialog, which) -> {
                    app.getSharedPreferences("player", Context.MODE_PRIVATE).edit()
                            .putInt("prebuffer_secs", BufferChoice.CHOICES[which]).apply();
                    dialog.dismiss();
                    render("prebuffer");
                })
                .setNegativeButton(I18n.t("Cancel"), null).show();
    }

    /**
     * Check automatically: saves the engine's {@link #UPDATE_CHECK} alone (not the unsaved
     * edits), and the engine applies it at once, with no restart.
     */
    private void saveUpdateCheck(boolean on) {
        app.request(I18n.t("Saving…"), () -> {
            try {
                SeedpipeService.saveSettingsNative(new JSONObject().put(UPDATE_CHECK, on).toString());
            } catch (IllegalStateException stopped) {
                throw new IOException(I18n.t("Seedpipe is stopped. Go back to Home and select Retry."));
            } catch (IllegalArgumentException error) {
                // The engine's own words, as the web console shows them.
                throw new IOException(I18n.t(error.getMessage()));
            }
            return on;
        }, saved -> {
            updateCheck = saved;
            // Off: no offer or notification until the next status poll says so.
            if (!saved) SeedpipeService.updateVersion = null;
            render(UPDATE_CHECK);
        });
    }

    /**
     * Web console, Control from network, Web apps or DLNA for smart TVs: saved in the "engine" preferences, then the service
     * stops and starts the engine (as for a new sign-in code), since the engine reads them only
     * at a fresh start; an in-place restart from Save and restart keeps them.
     */
    private void confirmSurface(String key, boolean on) {
        boolean console = SeedpipeService.WEB_CONSOLE.equals(key);
        boolean webApps = SeedpipeService.WEB_APPS.equals(key);
        boolean dlna = SeedpipeService.DLNA.equals(key);
        String title = I18n.t(console ? (on ? "Turn on the web console?" : "Turn off the web console?")
                : webApps ? (on ? "Allow web apps?" : "Turn off web apps?")
                : dlna ? (on ? "Turn on DLNA for smart TVs?" : "Turn off DLNA?")
                : (on ? "Allow control from the network?" : "Turn off control from the network?"));
        String message;
        if (dlna) {
            message = on ? "Smart TVs, Kodi and VLC on this network list Seedpipe as a media server and can browse"
                    + " and play every torrent in the library, without the sign-in code, and see Continue watching:"
                    + " what you are in the middle of. They cannot add, remove or change anything."
                    + " Turn this on only on a network you trust."
                    : "Smart TVs on this network no longer see Seedpipe. This device and the phone console keep working.";
        } else if (webApps) {
            message = on ? "Web apps such as Lampa, on this device or (with Control from network) another device,"
                    + " can use Seedpipe through its API once you allow them. Apps on this device can also start Seedpipe; one that asks for access can do so with this off."
                    : "Web apps can no longer read Seedpipe's answers. Players keep working.";
        } else if (console) {
            message = on ? "Phones and browsers can open the console again with the Phone code."
                    : "Phones and browsers can no longer open the console. This device, the API and playback keep working.";
        } else {
            message = on ? "Other devices on this network can manage Seedpipe through its API with the sign-in code,"
                    + " for example: seedpipe ls --server http://ADDRESS:PORT --token CODE --allow-http."
                    + " The code travels unencrypted, so turn this on only on a network you trust."
                    : "Only this device and the web console can manage Seedpipe again.";
        }
        new AlertDialog.Builder(app).setTitle(title)
                .setMessage(I18n.t(message) + " " + I18n.t("Seedpipe restarts, so playback stops for a few seconds."))
                .setNegativeButton(I18n.t("Cancel"), null)
                .setPositiveButton(I18n.t(on ? "Turn on" : "Turn off"), (dialog, which) -> applySurface(key, on))
                .show();
    }

    private void applySurface(String key, boolean on) {
        JSONObject unsaved = edits();
        app.request(I18n.t("Restarting Seedpipe…"), () -> {
            if (!app.getSharedPreferences("engine", Context.MODE_PRIVATE).edit().putBoolean(key, on).commit()) {
                throw new IOException(I18n.t("Could not save the setting."));
            }
            SeedpipeApi old = SeedpipeService.api;
            app.restartService();
            long deadline = System.currentTimeMillis() + LibraryActivity.RESTART_WAIT_MS;
            while (true) {
                SeedpipeApi client = SeedpipeService.api;
                if (client != null && client != old) {
                    try {
                        client.torrents();
                        return client;
                    } catch (ConnectException starting) {
                        // Listening any moment now.
                    }
                } else if (SeedpipeService.failure != null) {
                    throw new IOException(SeedpipeService.failure);
                }
                if (System.currentTimeMillis() > deadline) {
                    throw new IOException(I18n.t("Seedpipe did not come back. Select Retry on Home."));
                }
                Thread.sleep(250);
            }
        }, client -> app.openSettings(key, unsaved), text -> {
            // The engine may be gone: Home offers Retry.
            app.showHome();
            app.showError(text);
        });
    }

    /**
     * A new management token: the engine restarts with it, so every phone and browser signed
     * in with the old one (or holding its QR code) is signed out. Shows the new code after.
     */
    private void confirmNewSignInCode() {
        new AlertDialog.Builder(app).setTitle(I18n.t("Make a new sign-in code?"))
                .setMessage(I18n.t("Phones and browsers signed in now are signed out and must sign in again with a code"
                        + " from the Phone button. Other devices using the API need the new token.")
                        + " " + I18n.t("Seedpipe restarts, so playback stops for a few seconds."))
                .setNegativeButton(I18n.t("Cancel"), null)
                .setPositiveButton(I18n.t("New code"), (dialog, which) -> newSignInCode())
                .show();
    }

    private void newSignInCode() {
        app.request(I18n.t("Making a new sign-in code…"), () -> {
            String token = SeedpipeService.rotateToken(app);
            app.restartService();
            long deadline = System.currentTimeMillis() + LibraryActivity.RESTART_WAIT_MS;
            while (true) {
                SeedpipeApi client = SeedpipeService.api;
                if (client != null && token.equals(client.managementToken())) {
                    try {
                        return client.torrents();
                    } catch (ConnectException starting) {
                        // Listening any moment now.
                    }
                } else if (SeedpipeService.failure != null) {
                    throw new IOException(SeedpipeService.failure);
                }
                if (System.currentTimeMillis() > deadline) {
                    throw new IOException(I18n.t("Seedpipe did not come back. Select Retry on Home."));
                }
                Thread.sleep(250);
            }
        }, list -> {
            app.showHome();
            app.showLibrary(list);
            app.showWebConsole();
        }, text -> {
            // The engine may be gone: Home offers Retry.
            app.showHome();
            app.showError(text);
        });
    }

    /** Stop Seedpipe: the only way off on a TV, which has no notification shade. */
    /** The focus key of the Keep running in the background row. */
    static final String KEEP_ALIVE = "keep_alive";
    /** What the row showed when last drawn. */
    private boolean keptAlive;
    private boolean shownWebApps;
    private boolean shownLanControl;

    /**
     * Back from the TV's settings, and with each library poll: show the switches as they are now.
     * Allowing an app ({@link AccessPrompt}) turns Web apps and Control from network on.
     */
    void resumed() {
        if (keptAlive != KeepAliveService.enabled(app)) render(KEEP_ALIVE);
        var engine = app.getSharedPreferences("engine", Context.MODE_PRIVATE);
        if (shownWebApps != engine.getBoolean(SeedpipeService.WEB_APPS, false)) render(SeedpipeService.WEB_APPS);
        else if (shownLanControl != engine.getBoolean(SeedpipeService.LAN_CONTROL, false)) render(SeedpipeService.LAN_CONTROL);
    }

    /** Only the viewer can switch an accessibility service, in the TV's own settings: say why and open them. */
    private void confirmKeepAlive() {
        new AlertDialog.Builder(app).setTitle(I18n.t("Keep running in the background"))
                .setMessage(I18n.t(keptAlive
                        ? "To turn it off, select Seedpipe in the device's accessibility settings and switch it off."
                        : "Some devices close apps that work in the background, and Seedpipe stops until you open it again."
                        + " Android keeps an app running while its accessibility service is on."
                        + " Select Seedpipe in the device's accessibility settings and switch it on."
                        + " Android warns that such a service can observe your actions: Seedpipe's asks for none of that and cannot read the screen."))
                .setNegativeButton(I18n.t("Cancel"), null)
                .setPositiveButton(I18n.t("Open settings"), (dialog, which) -> {
                    try {
                        app.startActivity(new Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS));
                    } catch (RuntimeException missing) {
                        app.showError(I18n.t("This device has no accessibility settings to open."));
                    }
                })
                .show();
    }

    private void confirmStop() {
        new AlertDialog.Builder(app).setTitle(I18n.t("Stop Seedpipe?"))
                .setMessage(I18n.t("Playback on this device and on other devices stops, and phones cannot reach the console"
                        + " until you open Seedpipe again."))
                .setNegativeButton(I18n.t("Cancel"), null)
                .setPositiveButton(I18n.t("Stop"), (dialog, which) -> {
                    try {
                        app.startService(new Intent(app, SeedpipeService.class).setAction(SeedpipeService.STOP));
                    } catch (IllegalStateException error) {
                        app.showError(I18n.t("Could not stop the Seedpipe service."));
                        return;
                    }
                    app.finishAndRemoveTask();
                })
                .show();
    }

    /**
     * "seedpipe 0.1.0 (3f2a9c1d0b7e 2027-01-15)": the version and commit the library was built
     * from (the APK and the engine are one build). The APK's versionName, without the commit,
     * while the library is not loaded.
     */
    private String version() {
        try {
            return "seedpipe " + SeedpipeService.versionNative();
        } catch (UnsatisfiedLinkError notLoaded) {
            try {
                return "seedpipe " + app.getPackageManager().getPackageInfo(app.getPackageName(), 0).versionName;
            } catch (PackageManager.NameNotFoundException impossible) {
                return "seedpipe";
            }
        }
    }

    /** The files build.sh packages into assets/, in the order shown; the last is optional. */
    private static final String[] LICENSE_FILES = {"NOTICE", "LICENSE", "THIRD-PARTY-LICENSES.txt"};

    private void showLicenses() {
        app.request(I18n.t("Loading licenses…"), this::licenses, text -> app.showText(I18n.t("About"), I18n.t("Open-source licenses"), text));
    }

    /** The license files, one after another; read on the worker, as the third-party list may be long. */
    private String licenses() throws IOException {
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < LICENSE_FILES.length; i++) {
            byte[] bytes;
            try (InputStream input = app.getAssets().open(LICENSE_FILES[i])) {
                // InputStream.readAllBytes needs API 33; the app runs from 26.
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] buffer = new byte[8192];
                for (int read; (read = input.read(buffer)) != -1; ) out.write(buffer, 0, read);
                bytes = out.toByteArray();
            } catch (FileNotFoundException missing) {
                if (i == LICENSE_FILES.length - 1) continue;
                throw new IOException(I18n.t("The licenses are missing from this build."));
            }
            if (text.length() > 0) text.append("\n\n\n");
            text.append(new String(bytes, StandardCharsets.UTF_8).trim());
        }
        return text.toString();
    }

    private void showStops() {
        app.request(I18n.t("Loading…"), () -> {
                    String text = version() + "\n" + Stops.text(app);
                    try {
                        // The engine's warnings and the app's notes, this run's and the last one's.
                        String recent = SeedpipeService.recentNative();
                        if (!recent.isEmpty()) text += "\n\n" + recent;
                    } catch (LinkageError notLoaded) {
                        // The engine never started in this process: only Android's record.
                    }
                    return text;
                },
                text -> app.showText(I18n.t("About"), I18n.t("Recent stops"), text));
    }

    private void showPrivacy() {
        new AlertDialog.Builder(app).setTitle(I18n.t("Privacy"))
                .setMessage(I18n.t("Seedpipe's developers collect nothing: no accounts, analytics or crash reports."
                        + " Your library, settings and where you stopped stay on this device."
                        + " BitTorrent peers and trackers see your IP address and the torrents you download and share."
                        + " Posters load straight from the sites that host them, which see this device's address."
                        + " Where TMDB does not answer, its posters come from the mirror imagetmdb.com."
                        + " Once a day Seedpipe asks GitHub for the newest version, which sees this device's address and"
                        + " Seedpipe's version; this is on by default, and Check automatically in About turns it off."
                        + " Check for updates asks the same when you select it."
                        + " To delete everything, clear the app's storage in Android Settings."))
                .setPositiveButton(I18n.t("Done"), null)
                .show();
    }

    private void choosePreferredPlayer() {
        // Any video URL lists the same players as real streams.
        Intent probe = new Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse("http://127.0.0.1/video.mkv"), "video/*");
        List<LibraryActivity.Player> players = app.players(probe);
        String[] items = new String[players.size() + 1];
        items[0] = I18n.t("Ask every time");
        int checked = 0;
        String preferred = app.preferredPlayer();
        for (int i = 0; i < players.size(); i++) {
            items[i + 1] = players.get(i).name;
            if (players.get(i).component.flattenToString().equals(preferred)) checked = i + 1;
        }
        new AlertDialog.Builder(app).setTitle(I18n.t("Video player"))
                .setSingleChoiceItems(items, checked, (dialog, which) -> {
                    app.setPreferredPlayer(which == 0 ? null : players.get(which - 1));
                    dialog.dismiss();
                    render("player");
                })
                .setNegativeButton(I18n.t("Cancel"), null).show();
    }

    private String title(String key) {
        return I18n.t(switch (key) {
            case "cache_mib" -> "Memory cache for video";
            case CACHE_BURST -> "Grow the cache while downloading";
            case "peers" -> "Peers per torrent";
            case "bt_port" -> "BitTorrent port";
            case "stall_timeout_secs" -> "Stall timeout";
            case "dht" -> "DHT peer discovery";
            case "public_trackers" -> "Public trackers";
            case "natpmp" -> "NAT-PMP and PCP port mapping";
            case DOWNLOAD_LIMIT -> "Download limit";
            case UPLOAD_LIMIT -> "Upload limit";
            default -> "UPnP port mapping";
        });
    }

    private String hint(String key) {
        return I18n.t(switch (key) {
            case "cache_mib" -> "How far ahead to buffer. Larger values smooth fast connections but can slow startup on slow ones.";
            case CACHE_BURST -> "Lets the cache grow while a video downloads at full speed, only while the device has plenty of free memory.";
            case "peers" -> "How many peers to keep connected for each torrent.";
            case "bt_port" -> "The port other peers connect to. Automatic picks a free port and keeps it while it stays free.";
            case "stall_timeout_secs" -> "A stream stops after waiting this long for data.";
            case "dht" -> "Find peers without trackers.";
            case "public_trackers" -> "Also ask a built-in list of public trackers for peers. Not while DHT is off, nor for private torrents once their file list is known.";
            case "natpmp" -> "Forward the BitTorrent port with one small router message an hour.";
            case DOWNLOAD_LIMIT -> "Most seedpipe downloads per second, over all torrents. Blocks a stream needs right away are let through first.";
            case UPLOAD_LIMIT -> "Most seedpipe uploads per second, over all torrents.";
            default -> "Ask the router to forward the BitTorrent port so more peers can reach this device.";
        });
    }

    /** The value the next start uses, as shown in the row. */
    private String valueText(String key) {
        boolean set = draft.has(key);
        JSONObject source = set ? draft : defaults;
        return switch (key) {
            case "cache_mib" -> (set ? "" : I18n.t("Auto") + " · ") + nextInt(key) + " MiB";
            case CACHE_BURST -> {
                int burst = source.optInt(key);
                if (burst <= 0) yield I18n.t("Off");
                yield nextBursts() ? I18n.f("Up to %d MiB", burst) : I18n.t("Off: the memory cache is this large already");
            }
            case "peers" -> (set ? "" : I18n.t("Default") + " · ") + nextInt(key);
            case "bt_port" -> !set || draft.optInt(key) == 0 ? I18n.t("Automatic") : String.valueOf(draft.optInt(key));
            case "stall_timeout_secs" -> (set ? "" : I18n.t("Default") + " · ") + source.optInt(key) + " " + I18n.t("s");
            case DOWNLOAD_LIMIT, UPLOAD_LIMIT -> rate(source.optInt(key));
            default -> I18n.t(source.optBoolean(key) ? "On" : "Off");
        };
    }

    /** Under the BitTorrent port row while the engine could not bind it: on a free port instead, or outbound only. */
    private String notListening() {
        int fallback = running.optInt("bt_port");
        if (fallback != 0) {
            return I18n.f("BitTorrent port %1$d could not be bound (%2$s),"
                    + " so this device listens on port %3$d until the engine restarts."
                    + " Peers can still connect, but a router forward for port %1$d does not reach it.", btPortFailed, btPortError, fallback)
                    + " " + I18n.t("Choose another port or Automatic, then Save and restart.");
        }
        return I18n.f("Not listening for peers: BitTorrent port %d could not be bound (%s), nor any other."
                + " Other peers cannot connect to this device.", btPortFailed, btPortError)
                + " " + I18n.t(running.optBoolean("dht") ? "Seedpipe still connects out and asks trackers and the DHT for peers."
                        : "Seedpipe still connects out and asks trackers for peers.")
                + " " + I18n.t("Choose another port or Automatic, then Save and restart.");
    }

    /** A rate limit in KiB/s as the rows show it: Off, KiB/s, or MiB/s when whole. */
    static String rate(int kib) {
        if (kib <= 0) return I18n.t("Off");
        return kib % 1024 == 0 ? kib / 1024 + " MiB/s" : kib + " KiB/s";
    }

    /** The value of `key` the next start uses: the draft's, or else the default, within the device's limit. */
    private int nextInt(String key) {
        return Math.min((draft.has(key) ? draft : defaults).optInt(key), limits.optInt(key, Integer.MAX_VALUE));
    }

    /** Whether the next start lets the cache grow. */
    private boolean nextBursts() {
        return CacheBurst.ceiling(nextInt(CACHE_BURST), nextInt("cache_mib")) != 0;
    }

    /** "Running: …" when the engine runs with something else than the next start would use. */
    private String pendingText(String key) {
        // Saved and applied at once: nothing waits for a restart.
        if (key.equals(DOWNLOAD_LIMIT) || key.equals(UPLOAD_LIMIT)) return null;
        JSONObject next = draft.has(key) ? draft : defaults;
        if (key.equals("bt_port")) {
            int port = next.optInt(key);
            // Restarting on the port that just failed would fail the same way, so,
            // as in the web console, that port alone is not a change to apply.
            if (btPortError != null) {
                int fallback = running.optInt(key);
                String now = fallback != 0 ? I18n.f("Running on %d", fallback) : I18n.t("Not listening");
                return port != 0 && port != btPortFailed ? now + restartNote : now;
            }
            return port != 0 && port != running.optInt(key) ? I18n.f("Running on %d", running.optInt(key)) + restartNote : null;
        }
        if (key.equals("dht") || key.equals("public_trackers") || key.equals("upnp") || key.equals("natpmp")) {
            boolean now = running.optBoolean(key);
            return next.optBoolean(key) != now ? I18n.t(now ? "Running on" : "Running off") + restartNote : null;
        }
        if (key.equals(CACHE_BURST)) {
            int now = CacheBurst.ceiling(running.optInt(CACHE_BURST), running.optInt("cache_mib"));
            int then = CacheBurst.ceiling(nextInt(CACHE_BURST), nextInt("cache_mib"));
            if (then == now) return null;
            return (now == 0 ? I18n.t("Running off") : then == 0 ? I18n.t("Running on") : I18n.f("Running %s", now + " MiB")) + restartNote;
        }
        int now = running.optInt(key);
        if (nextInt(key) == now) return null;
        String unit = key.equals("cache_mib") ? " MiB" : key.equals("stall_timeout_secs") ? " " + I18n.t("s") : "";
        return I18n.f("Running %s", now + unit) + restartNote;
    }

    /** Whether the next start would run with something else than the engine does now. */
    private boolean pending(String key) {
        String text = pendingText(key);
        return text != null && text.endsWith(restartNote);
    }

    private void edit(String key) {
        switch (key) {
            case "dht", "public_trackers", "upnp", "natpmp" -> {
                put(key, !(draft.has(key) ? draft : defaults).optBoolean(key));
                render(key);
            }
            case CACHE_BURST -> {
                // Off is 0; on is the default size (a size set from the console stays until then).
                if (nextBursts()) put(key, 0);
                else draft.remove(key);
                render(key);
            }
            case "cache_mib" -> choose(key, I18n.t("Memory cache for video"), "MiB", new int[]{32, 48, 64, 96, 128, 192, 256}, I18n.t("Auto"));
            case "peers" -> choose(key, I18n.t("Peers per torrent"), "", new int[]{20, 30, 40, 60, 80, 120}, I18n.t("Default"));
            case "stall_timeout_secs" -> choose(key, I18n.t("Stall timeout"), I18n.t("s"), new int[]{15, 20, 30, 45, 60, 120}, I18n.t("Default"));
            case DOWNLOAD_LIMIT -> chooseRate(key, DOWNLOAD_CHOICES);
            case UPLOAD_LIMIT -> chooseRate(key, UPLOAD_CHOICES);
            default -> choosePort();
        }
    }

    /** A list dialog: the default first, then fixed values; the current one is checked. */
    private void choose(String key, String heading, String unit, int[] values, String defaultWord) {
        String suffix = unit.isEmpty() ? "" : " " + unit;
        int most = limits.optInt(key, Integer.MAX_VALUE);
        values = java.util.Arrays.stream(values).filter(v -> v != defaults.optInt(key) && v <= most).toArray();
        String[] items = new String[values.length + 1];
        items[0] = defaultWord + " (" + defaults.optInt(key) + suffix + ")";
        int checked = draft.has(key) ? -1 : 0;
        for (int i = 0; i < values.length; i++) {
            items[i + 1] = values[i] + suffix;
            if (draft.has(key) && nextInt(key) == values[i]) checked = i + 1;
        }
        int[] choices = values;
        new AlertDialog.Builder(app).setTitle(heading)
                .setSingleChoiceItems(items, checked, (dialog, which) -> {
                    if (which == 0) draft.remove(key);
                    else put(key, choices[which - 1]);
                    dialog.dismiss();
                    render(key);
                })
                .setNegativeButton(I18n.t("Cancel"), null).show();
    }

    /** Off, then fixed limits; the one chosen is saved and applied at once, with no restart. */
    private void chooseRate(String key, int[] values) {
        int now = (draft.has(key) ? draft : defaults).optInt(key);
        String[] items = new String[values.length + 1];
        items[0] = rate(0);
        int checked = now <= 0 ? 0 : -1;
        for (int i = 0; i < values.length; i++) {
            items[i + 1] = rate(values[i]);
            if (values[i] == now) checked = i + 1;
        }
        new AlertDialog.Builder(app).setTitle(title(key))
                .setSingleChoiceItems(items, checked, (dialog, which) -> {
                    dialog.dismiss();
                    int chosen = which == 0 ? 0 : values[which - 1];
                    // Off is the default when no limit is set at launch: then nothing is saved.
                    saveRate(key, chosen == defaults.optInt(key) ? null : chosen);
                })
                .setNegativeButton(I18n.t("Cancel"), null).show();
    }

    /** Save one rate limit alone (not the unsaved edits), null for the default; the engine applies it at once. */
    private void saveRate(String key, Integer kib) {
        app.request(I18n.t("Saving…"), () -> {
            try {
                SeedpipeService.saveSettingsNative(new JSONObject().put(key, kib == null ? JSONObject.NULL : kib).toString());
            } catch (IllegalStateException stopped) {
                throw new IOException(I18n.t("Seedpipe is stopped. Go back to Home and select Retry."));
            } catch (IllegalArgumentException error) {
                // The engine's own words, as the web console shows them.
                throw new IOException(I18n.t(error.getMessage()));
            }
            return key;
        }, ignored -> {
            if (kib == null) {
                saved.remove(key);
                draft.remove(key);
            } else {
                try {
                    saved.put(key, kib);
                } catch (org.json.JSONException impossible) {
                    throw new IllegalStateException(impossible);
                }
                put(key, kib);
            }
            render(key);
        });
    }

    private void choosePort() {
        EditText input = app.field(I18n.t("1024 to 65535, or 0 for automatic"));
        input.setInputType(InputType.TYPE_CLASS_NUMBER);
        if (draft.has("bt_port") && draft.optInt("bt_port") != 0) input.setText(String.valueOf(draft.optInt("bt_port")));
        AlertDialog dialog = new AlertDialog.Builder(app).setTitle(I18n.t("BitTorrent port")).setView(input)
                .setNegativeButton(I18n.t("Cancel"), null)
                .setNeutralButton(I18n.t("Automatic"), (ignored, which) -> {
                    draft.remove("bt_port");
                    render("bt_port");
                })
                .setPositiveButton(I18n.t("Set"), null).create();
        dialog.setOnShowListener(ignored -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            int port;
            try {
                port = Integer.parseInt(input.getText().toString().trim());
            } catch (NumberFormatException error) {
                port = -1;
            }
            if (port != 0 && (port < 1024 || port > 65535)) {
                input.setError(I18n.t("Enter 1024 to 65535, or 0 for automatic"));
                return;
            }
            if (port == 0) draft.remove("bt_port");
            else put("bt_port", port);
            dialog.dismiss();
            render("bt_port");
        }));
        dialog.show();
    }

    private void reset() {
        for (String key : SETTING_KEYS) draft.remove(key);
        render("actions");
    }

    /** Whether a restart would change anything: an edit, or a saved value the engine does not run yet. */
    private boolean changed() {
        if (edits().length() > 0) return true;
        for (String key : SETTING_KEYS) if (pending(key)) return true;
        return false;
    }

    /**
     * What `draft` changes of `saved`, null for a setting put back to its default. Only this is
     * sent, or kept while the screen reopens, so a save keeps what the web console changed since.
     */
    JSONObject edits() {
        JSONObject edits = new JSONObject();
        for (String key : SETTING_KEYS) {
            Object before = saved.isNull(key) ? JSONObject.NULL : saved.opt(key);
            Object after = draft.isNull(key) ? JSONObject.NULL : draft.opt(key);
            if (String.valueOf(before).equals(String.valueOf(after))) continue;
            try {
                edits.put(key, after);
            } catch (org.json.JSONException impossible) {
                throw new IllegalStateException(impossible);
            }
        }
        return edits;
    }

    /** Make the changes `edits` describes (see {@link #edits()}) to `settings`. */
    private static void apply(JSONObject edits, JSONObject settings) {
        for (String key : SETTING_KEYS) {
            if (!edits.has(key)) continue;
            if (edits.isNull(key)) settings.remove(key);
            else LibraryActivity.copy(edits, settings, key);
        }
    }

    /**
     * Save and restart: nothing to do when nothing changed; while streams play (here or on
     * another device through the console), ask first, since the restart cuts them off.
     */
    private void save() {
        if (!changed()) {
            app.showHome();
            app.showError(I18n.t("Nothing changed, so the engine kept running."));
            return;
        }
        JSONObject edits = edits();
        app.request(I18n.t("Checking for playback…"), () -> LibraryActivity.api().activeStreams(), streams -> {
            if (streams == 0) {
                restart(edits);
                return;
            }
            new AlertDialog.Builder(app).setTitle(I18n.t("Restart while playing?"))
                    .setMessage(I18n.plural(streams, "%d video is playing on this device or another one.",
                            "%d videos are playing on this device or another one.")
                            + " " + I18n.t("The restart stops playback for a few seconds."))
                    .setNegativeButton(I18n.t("Cancel"), null)
                    .setPositiveButton(I18n.t("Restart"), (dialog, which) -> restart(edits))
                    .show();
        });
    }

    /** Save, restart the engine, wait for it to answer again, then return Home. */
    private void restart(JSONObject edits) {
        app.request(I18n.t("Restarting the engine…"), () -> {
            try {
                SeedpipeService.saveSettingsNative(edits.toString());
            } catch (IllegalArgumentException | IllegalStateException error) {
                // The engine's own words, as the web console shows them.
                throw new IOException(I18n.t(error.getMessage()));
            }
            // This screen stays when the wait below is cancelled or fails: what is saved now is
            // then no longer an edit, and putting it back is one.
            app.runOnUiThread(() -> apply(edits, saved));
            SeedpipeService.restartNative();
            // "restarting" from now until the new engine runs or the restart gives up (the old
            // one keeps answering for half a second meanwhile).
            long deadline = System.currentTimeMillis() + LibraryActivity.RESTART_WAIT_MS;
            JSONObject state;
            while ("restarting".equals((state = SeedpipeService.restartState()).optString("state"))) {
                if (System.currentTimeMillis() > deadline) throw new IOException(I18n.t("The engine did not come back. Select Retry on Home."));
                Thread.sleep(250);
            }
            if ("failed".equals(state.optString("state"))) {
                throw new IOException(I18n.f("The engine did not come back (%s). Select Retry on Home.", state.optString("error")));
            }
            while (true) {
                try {
                    return LibraryActivity.api().torrents();
                } catch (Exception error) {
                    Log.d(LibraryActivity.TAG, "Waiting for the engine after a restart", error);
                    if (System.currentTimeMillis() > deadline) throw new IOException(I18n.t("The engine did not come back. Select Retry on Home."));
                    Thread.sleep(500);
                }
            }
        }, list -> {
            app.showHome();
            app.showLibrary(list);
            JSONObject state = SeedpipeService.restartState();
            app.showError("defaults".equals(state.optString("state"))
                    ? I18n.f("These settings kept the engine from starting (%s). It runs with the defaults; change the settings and try again.",
                            state.optString("error"))
                    : I18n.t("Settings saved. The engine restarted with them."));
        });
    }

    private void put(String key, Object value) {
        try {
            draft.put(key, value);
        } catch (org.json.JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }
}
