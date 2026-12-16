package local.ttlab.gallery;

import android.app.Dialog;
import android.view.WindowInsets;
import android.widget.ImageButton;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.util.function.Consumer;

final class GallerySettings {
    static void show(SecureActivity activity, Runnable connections, Consumer<LinearLayout> preferences, Runnable help) {
        if (!GalleryWorkspace.usable(activity)) return;
        Dialog dialog = new SecureDialogs.Dialog(activity, R.style.GalleryLibraryTheme);
        LinearLayout page = GalleryWorkspace.page(activity);
        LinearLayout bar = GalleryWorkspace.toolbar(activity, activity.getString(R.string.vault_settings_title), null, null);
        ImageButton back = GalleryUi.icon(activity, R.drawable.ic_gallery_back, activity.getString(R.string.vault_back));
        back.setOnClickListener(view -> dialog.dismiss());
        bar.addView(back, 0);
        page.addView(bar);
        ScrollView scroll = new ScrollView(activity);
        LinearLayout rows = new LinearLayout(activity);
        rows.setOrientation(LinearLayout.VERTICAL);
        rows.setPadding(activity.dp(16), 0, activity.dp(16), activity.dp(20));
        GalleryWorkspace.sectionLabel(activity, rows, activity.getString(R.string.vault_settings_library));
        GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_settings_sources), UiSource.label(activity, activity.state.key), () -> {
            dialog.dismiss();
            connections.run();
        });
        preferences.accept(rows);
        GalleryWorkspace.sectionLabel(activity, rows, activity.getString(R.string.vault_settings_privacy));
        if (DesktopSharing.settingsAvailable(activity)) {
            GalleryWorkspace.link(activity, rows, activity.getString(DesktopSharing.active() ? R.string.desktop_stop : R.string.desktop_title),
                    activity.getString(R.string.desktop_summary), () -> {
                        dialog.dismiss();
                        DesktopSharing.prompt(activity);
                    });
        }
        if (DesktopSharing.isDesktop(activity)) {
            GalleryWorkspace.link(activity, rows, activity.getString(R.string.desktop_stop),
                    activity.getString(R.string.desktop_phone_only), () -> { dialog.dismiss(); DesktopSharing.end(activity); });
        } else {
        if(!StrictVault.protectedMode())GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_settings_biometrics), activity.getString(R.string.vault_settings_biometrics_optional), () -> {
            dialog.dismiss();
            BiometricUnlock.showSettings(activity);
        });
        else GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_strict_biometric_title),
                StrictBiometric.enabled(activity) ? activity.getString(R.string.vault_settings_strict_fingerprint_enabled) : activity.getString(R.string.vault_settings_strict_fingerprint_disabled),
                () -> { dialog.dismiss(); StrictBiometric.settings(activity); });
        GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_strict_title),
                StrictVault.protectedMode() ? activity.getString(R.string.vault_settings_strict_enabled) : activity.getString(R.string.vault_settings_strict_disabled),
                () -> { dialog.dismiss(); DesktopSharing.end(); StrictUnlock.settings(activity); });
        GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_backup_title), activity.getString(R.string.vault_backup_export_restore), () -> {
            DesktopSharing.end();
            activity.startActivity(activity.sourceIntent(RecoveryActivity.class));
        });
        GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_settings_protection), activity.getString(R.string.vault_settings_protection_summary), help);
        GalleryWorkspace.link(activity, rows, activity.getString(R.string.vault_settings_lock_library),
                StrictVault.protectedMode() ? activity.getString(R.string.vault_settings_lock_phrase) : activity.getString(R.string.vault_settings_lock_pin), () -> {
            dialog.dismiss();
            activity.lock();
        });
        }
        TextView version = activity.text(activity.getString(R.string.vault_settings_version, activity.getString(R.string.gallery_app_name), BuildConfig.VERSION_NAME), 12,
                activity.getColor(R.color.gallery_muted));
        version.setPadding(activity.dp(12), activity.dp(24), activity.dp(12), 0);
        rows.addView(version);
        scroll.addView(rows);
        page.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        dialog.setContentView(page);
        dialog.getWindow().getDecorView().setOnApplyWindowInsetsListener((view, insets) -> {
            android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return insets;
        });
        dialog.show();
        dialog.getWindow().setLayout(-1, -1);
    }
}
