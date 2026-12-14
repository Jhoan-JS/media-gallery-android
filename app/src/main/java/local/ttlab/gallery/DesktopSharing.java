package local.ttlab.gallery;

import android.app.ActivityManager;
import android.app.ActivityOptions;
import android.app.KeyguardManager;
import android.content.Intent;
import android.hardware.display.DisplayManager;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.Display;
import android.widget.EditText;
import android.widget.Toast;

import java.security.SecureRandom;
import java.util.LinkedHashSet;
import java.util.Locale;
import java.util.Set;
import java.util.UUID;

final class DesktopSharing {
    static final String EXTRA_SESSION = "desktop-session";
    private static final long PAIRING_MS = 90_000L;
    private static final long SESSION_MS = 30 * 60_000L;
    private static final SecureRandom RANDOM = new SecureRandom();
    private static Session session;

    private DesktopSharing() {}

    static boolean requested(SecureActivity activity) {
        return (activity instanceof DesktopLibraryActivity || activity instanceof ViewerActivity)
                && activity.getIntent().hasExtra(EXTRA_SESSION);
    }

    static boolean settingsAvailable(SecureActivity activity) {
        return Build.VERSION.SDK_INT >= 33 && activity.getDisplay() != null
                && activity.getDisplay().getDisplayId() == Display.DEFAULT_DISPLAY
                && activity.state != null && (active() || !StrictVault.protectedMode()
                && DesktopGrant.supportsSource(activity.state.key));
    }

    static boolean active() { return session != null && session.confirmed; }

    static void prompt(SecureActivity activity) {
        if (active()) {
            end();
            return;
        }
        if (!settingsAvailable(activity) || !unlocked(activity)) return;
        if (session != null) {
            if (activity.state.key.equals(session.grant.source)) {
                confirm(activity, session);
                return;
            }
            end();
        }
        DisplayManager displays = activity.getSystemService(DisplayManager.class);
        if (displays == null) return;
        Display target = null;
        for (Display display : displays.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)) {
            if (!shareable(display)) continue;
            if (target != null) {
                hint(activity, R.string.desktop_one_display);
                return;
            }
            target = display;
        }
        if (target == null) {
            hint(activity, R.string.desktop_connect_display);
            return;
        }
        int displayId = target.getDisplayId();
        DesktopGrant challenge = new DesktopGrant(UUID.randomUUID().toString(), activity.state.key, displayId,
                SystemClock.elapsedRealtime() + PAIRING_MS);
        Intent pairing = new Intent(activity, DesktopPairingActivity.class).putExtra(EXTRA_SESSION, challenge.token)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS);
        if (!canLaunch(activity, displayId, pairing)) {
            hint(activity, R.string.desktop_display_unavailable);
            return;
        }
        Session pending = new Session(displays, challenge);
        session = pending;
        displays.registerDisplayListener(pending, pending.main);
        pending.main.postDelayed(pending.expire, PAIRING_MS);
        try {
            activity.startActivity(pairing, ActivityOptions.makeBasic().setLaunchDisplayId(displayId).toBundle());
            confirm(activity, pending);
        } catch (RuntimeException unavailable) {
            end();
            hint(activity, R.string.desktop_display_unavailable);
        }
    }

    private static void confirm(SecureActivity activity, Session pending) {
        EditText input = new EditText(activity);
        input.setHint(R.string.desktop_code);
        input.setSingleLine(true);
        input.setInputType(android.text.InputType.TYPE_CLASS_NUMBER | android.text.InputType.TYPE_NUMBER_VARIATION_PASSWORD);
        input.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        input.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(6)});
        input.setSaveEnabled(false);
        input.setImportantForAutofill(android.view.View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        new SecureDialogs.Builder(activity).setTitle(R.string.desktop_title)
                .setMessage(activity.getString(R.string.desktop_confirm, UiSource.label(activity, pending.grant.source)))
                .setView(input)
                .setNegativeButton(android.R.string.cancel, (dialog, which) -> { if (session == pending) end(); })
                .setPositiveButton(R.string.desktop_start, (dialog, which) -> start(activity, pending, input.getText().toString()))
                .show();
    }

    private static void start(SecureActivity activity, Session pending, String answer) {
        int displayId = pending.grant.displayId;
        String source = pending.grant.source;
        if (session != pending || pending.confirmed || !settingsAvailable(activity) || !unlocked(activity)) return;
        if (!pending.code.equals(answer) || !pending.grant.allows(pending.grant.token, activity.state.key,
                displayId, SystemClock.elapsedRealtime()) || pending.pairing == null
                || pending.pairing.isFinishing() || pending.pairing.isDestroyed() || !shareable(pending.pairing.getDisplay())
                || pending.pairing.getDisplay().getDisplayId() != displayId
                || !shareable(pending.displays.getDisplay(displayId))) {
            end();
            hint(activity, R.string.desktop_code_invalid);
            return;
        }
        DesktopGrant grant = new DesktopGrant(pending.grant.token, source, displayId, SystemClock.elapsedRealtime() + SESSION_MS);
        Intent launch = activity.sourceIntent(DesktopLibraryActivity.class)
                .putExtra(EXTRA_SESSION, grant.token)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS);
        if (!canLaunch(activity, displayId, launch)) {
            end();
            hint(activity, R.string.desktop_display_unavailable);
            return;
        }
        pending.grant = grant;
        pending.confirmed = true;
        pending.main.removeCallbacks(pending.expire);
        pending.main.postDelayed(pending.expire, SESSION_MS);
        pending.closePairingWindow();
        try {
            activity.startActivity(launch, ActivityOptions.makeBasic().setLaunchDisplayId(displayId).toBundle());
        } catch (RuntimeException unavailable) {
            end();
            hint(activity, R.string.desktop_display_unavailable);
        }
    }

    static String pairingCode(DesktopPairingActivity activity) {
        Session pending = session;
        Display display = activity.getDisplay();
        if (pending == null || pending.confirmed || !shareable(display)
                || !pending.grant.allows(activity.getIntent().getStringExtra(EXTRA_SESSION), pending.grant.source,
                        display.getDisplayId(), SystemClock.elapsedRealtime())) return null;
        pending.pairing = activity;
        return pending.code;
    }

    private static boolean shareable(Display display) {
        return display != null && display.isValid() && display.getDisplayId() != Display.DEFAULT_DISPLAY
                && (display.getFlags() & Display.FLAG_PRESENTATION) != 0
                && "scrcpy".equals(display.getName());
    }

    private static boolean canLaunch(SecureActivity activity, int displayId, Intent intent) {
        ActivityManager manager = activity.getSystemService(ActivityManager.class);
        return manager != null && manager.isActivityStartAllowedOnDisplay(activity, displayId, intent);
    }

    private static boolean unlocked(SecureActivity activity) {
        KeyguardManager keyguard = activity.getSystemService(KeyguardManager.class);
        DisplayManager displays = activity.getSystemService(DisplayManager.class);
        return State.unlocked && !State.maintenance && !StrictVault.protectedMode()
                && !activity.isFinishing() && !activity.isDestroyed() && Profiles.active(activity)
                && displays != null && phoneScreenOn(displays) && StrictUnlock.screenOn(activity)
                && keyguard != null && !keyguard.isDeviceLocked();
    }

    private static boolean phoneScreenOn(DisplayManager displays) {
        Display phone = displays.getDisplay(Display.DEFAULT_DISPLAY);
        return phone != null && phone.getState() == Display.STATE_ON;
    }

    static boolean allowed(SecureActivity activity) {
        Session current = session;
        Display display = activity.getDisplay();
        return current != null && current.confirmed && requested(activity) && shareable(display) && activity.state != null
                && current.grant.allows(activity.getIntent().getStringExtra(EXTRA_SESSION), activity.state.key,
                        display.getDisplayId(), SystemClock.elapsedRealtime()) && unlocked(activity);
    }

    static void track(SecureActivity activity) {
        if (session != null) session.windows.add(activity);
    }

    static void detach(SecureActivity activity) {
        if (session != null) session.windows.remove(activity);
    }

    static void end(SecureActivity activity) {
        if (session != null && session.grant.token.equals(activity.getIntent().getStringExtra(EXTRA_SESSION))) end();
    }

    static void end() {
        Session ending = session;
        if (ending == null) return;
        session = null;
        ending.main.removeCallbacks(ending.expire);
        ending.displays.unregisterDisplayListener(ending);
        ending.closePairingWindow();
        for (SecureActivity window : ending.windows) window.endDesktopPresentation();
    }

    private static void hint(SecureActivity activity, int message) {
        Toast.makeText(activity, message, Toast.LENGTH_LONG).show();
    }

    private static final class Session implements DisplayManager.DisplayListener {
        final DisplayManager displays;
        DesktopGrant grant;
        final String code = String.format(Locale.ROOT, "%06d", RANDOM.nextInt(1_000_000));
        boolean confirmed;
        DesktopPairingActivity pairing;
        final Set<SecureActivity> windows = new LinkedHashSet<>();
        final Handler main = new Handler(Looper.getMainLooper());
        final Runnable expire = () -> { if (session == this) end(); };

        Session(DisplayManager displays, DesktopGrant grant) {
            this.displays = displays;
            this.grant = grant;
        }

        void closePairingWindow() {
            if (pairing == null) return;
            pairing.finish();
            pairing = null;
        }

        @Override public void onDisplayAdded(int displayId) {}

        @Override public void onDisplayRemoved(int displayId) {
            if (session == this && displayId == grant.displayId) end();
        }

        @Override public void onDisplayChanged(int displayId) {
            if (session != this) return;
            if (displayId == Display.DEFAULT_DISPLAY && !phoneScreenOn(displays)) end();
            if (displayId == grant.displayId && !shareable(displays.getDisplay(displayId))) end();
        }
    }
}
