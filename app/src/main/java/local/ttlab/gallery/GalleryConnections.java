package local.ttlab.gallery;

import android.content.Context;
import android.view.View;
import android.widget.TextView;

import java.util.function.Consumer;

final class GalleryConnections {
    static View page(SecureActivity activity, Consumer<String> select, Runnable openLibrary,
                     Runnable configure, Runnable settings) {
        State origin = activity.state;
        long expected = activity.unlockEpoch();
        return GalleryWorkspace.directory(activity, activity.getString(R.string.lib_sources), activity.getString(R.string.lib_current_source), rows -> {
            boolean local = SourceId.local(origin.key);
            TextView status = GalleryWorkspace.link(activity, rows, UiSource.label(activity, origin.key),
                    local ? activity.getString(R.string.lib_encrypted_local_copies) : activity.getString(R.string.lib_checking_connection), openLibrary);
            status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            if (!DesktopSharing.isDesktop(activity)) GalleryWorkspace.link(activity, rows, local ? activity.getString(R.string.lib_import_files) : activity.getString(R.string.lib_set_up_connection),
                    local ? activity.getString(R.string.lib_add_local_media) : activity.getString(R.string.lib_session_permissions_access), configure);
            GalleryWorkspace.sectionLabel(activity, rows, activity.getString(R.string.lib_other_libraries));
            for (String key : UiSource.SOURCES) {
                if (origin.key.equals(key)) continue;
                GalleryWorkspace.link(activity, rows, UiSource.label(activity, key), sourceDetail(activity, key), () -> select.accept(key));
            }
            OfficialCatalogueActivity.sourceLink(activity, rows, () -> {});
            if (!local) origin.database.execute(() -> {
                String result;
                try {
                    if (origin.source instanceof WebSource) {
                        result = ((WebSource) origin.source).enabled() ? activity.getString(R.string.lib_connected)
                                : activity.getString(R.string.lib_setup_pending);
                    } else {
                        origin.source.checkAuthorization();
                        result = activity.getString(R.string.lib_connected);
                    }
                } catch (Exception failure) {
                    result = SourceId.web(origin.key) ? WebSource.message(activity, failure)
                            : ConnectionMessage.describe(activity, failure, origin.key);
                }
                String message = result;
                activity.runOnUiThread(() -> {
                    if (activity.state == origin && activity.biometricCurrent(expected) && status.isAttachedToWindow()) {
                        status.setText(message);
                    }
                });
            });
        }, settings);
    }

    static String sourceDetail(Context context, String key) {
        if (SourceId.local(key)) return context.getString(R.string.lib_encrypted_storage);
        if (SourceId.web(key)) return context.getString(R.string.lib_search_tags);
        return context.getString(R.string.lib_authorized_chats_and_channels);
    }
}
