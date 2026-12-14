package local.ttlab.gallery;

import android.app.Activity;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.TextView;

/** A dedicated window with a disposable code and no access to the library. */
public final class DesktopPairingActivity extends Activity {
    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        String code = DesktopSharing.pairingCode(this);
        if (code == null || Build.VERSION.SDK_INT < 33) { finish(); return; }
        setRecentsScreenshotEnabled(false);
        getWindow().setHideOverlayWindows(true);
        LinearLayout panel = new LinearLayout(this);
        panel.setGravity(Gravity.CENTER);
        panel.setOrientation(LinearLayout.VERTICAL);
        int padding = GalleryUi.dp(this, 24);
        panel.setPadding(padding, padding, padding, padding);
        panel.setBackgroundColor(getColor(R.color.gallery_surface));
        TextView title = GalleryUi.text(this, getString(R.string.desktop_show_code), 24, getColor(R.color.gallery_foreground));
        title.setGravity(Gravity.CENTER);
        panel.addView(title);
        TextView number = GalleryUi.text(this, code, 52, getColor(R.color.gallery_primary));
        number.setGravity(Gravity.CENTER);
        number.setPadding(0, padding, 0, 0);
        panel.addView(number);
        setContentView(panel);
    }
}
