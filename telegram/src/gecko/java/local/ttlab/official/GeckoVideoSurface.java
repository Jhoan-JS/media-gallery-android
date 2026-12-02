package local.ttlab.official;

import android.app.Activity;
import android.content.Context;
import android.content.ContextWrapper;
import android.content.pm.ApplicationInfo;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.View;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Map;
import org.json.JSONObject;
import org.mozilla.geckoview.AllowOrDeny;
import org.mozilla.geckoview.GeckoResult;
import org.mozilla.geckoview.GeckoRuntime;
import org.mozilla.geckoview.GeckoRuntimeSettings;
import org.mozilla.geckoview.GeckoSession;
import org.mozilla.geckoview.GeckoSessionSettings;
import org.mozilla.geckoview.GeckoView;
import org.mozilla.geckoview.MediaSession;
import org.mozilla.geckoview.WebExtension;
import org.mozilla.geckoview.WebExtensionController;

public final class GeckoVideoSurface implements OfficialVideoSurface {
    private static final String BLOCKER = "uBlock0@raymondhill.net";
    private static final String BLOCKER_ASSET = "resource://android/assets/ublock-origin.xpi";
    private static final String OBSERVER = "player-focus@media-gallery.local";
    private static GeckoRuntime runtime;
    private GeckoSession session;
    private GeckoView view;
    private String resolution;
    private int observedDuration;
    private boolean diagnostics;
    private boolean ready;

    @Override public void start(Activity activity, String page, int expectedDurationMs, int resumeMs,
                                String resumeMedia, Events events) {
        Uri requestedPage = Uri.parse(page);
        boolean erome = "www.erome.com".equals(requestedPage.getHost());
        boolean debug = (activity.getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        diagnostics = debug;
        if (runtime == null) {
            File profile = new File(activity.getNoBackupFilesDir(), "official-gecko");
            if (!profile.isDirectory() && !profile.mkdirs()) {
                throw new IllegalStateException("Video profile unavailable");
            }
            Context engineContext = new ContextWrapper(activity.getApplicationContext()) {
                @Override public Context getApplicationContext() { return this; }
                @Override public ClassLoader getClassLoader() { return GeckoVideoSurface.class.getClassLoader(); }
            };
            runtime = GeckoRuntime.create(engineContext, new GeckoRuntimeSettings.Builder()
                    .arguments(new String[]{"-profile", profile.getAbsolutePath()})
                    .configFilePath(mediaConfiguration(activity, profile))
                    .allowInsecureConnections(GeckoRuntimeSettings.HTTPS_ONLY)
                    .aboutConfigEnabled(false).remoteDebuggingEnabled(false)
                    .consoleOutput(debug)
                    .extensionsWebAPIEnabled(false).loginAutofillEnabled(false)
                    .crashPullNeverShowAgain(true).isolatedProcessEnabled(true)
                    .appZygoteProcessEnabled(false).build());
            runtime.getWebExtensionController().setPromptDelegate(new WebExtensionController.PromptDelegate() {
                @Override public GeckoResult<WebExtension.PermissionPromptResponse> onInstallPromptRequest(
                        WebExtension extension, String[] permissions, String[] origins, String[] dataCollection) {
                    boolean allowed = BLOCKER.equals(extension.id);
                    return GeckoResult.fromValue(new WebExtension.PermissionPromptResponse(allowed, allowed, false));
                }
            });
        }
        GeckoSession playing = new GeckoSession(new GeckoSessionSettings.Builder().usePrivateMode(true)
                .suspendMediaWhenInactive(true).build());
        session = playing;
        view = new GeckoView(activity);
        view.setAlpha(0f);
        view.setAutofillEnabled(false);
        playing.setNavigationDelegate(new GeckoSession.NavigationDelegate() {
            @Override public GeckoResult<AllowOrDeny> onLoadRequest(GeckoSession s, LoadRequest request) {
                return page.equals(request.uri) || (erome && sameVideoPage(requestedPage, request.uri))
                        ? GeckoResult.allow() : GeckoResult.deny();
            }

            @Override public GeckoResult<AllowOrDeny> onSubframeLoadRequest(GeckoSession s, LoadRequest request) {
                Uri target = Uri.parse(request.uri);
                String scheme = target.getScheme();
                String host = target.getHost();
                return ("https".equals(scheme) && (!erome || "www.erome.com".equals(host))) || "blob".equals(scheme)
                        || "about:blank".equals(request.uri) || "about:srcdoc".equals(request.uri)
                        ? GeckoResult.allow() : GeckoResult.deny();
            }
        });
        playing.setContentDelegate(new GeckoSession.ContentDelegate() {
            @Override public void onFullScreen(GeckoSession s, boolean active) { events.fullscreen(active); }
            @Override public void onCrash(GeckoSession s) { events.failed(); }
            @Override public void onKill(GeckoSession s) { events.failed(); }
        });
        if (debug) {
            playing.setProgressDelegate(new GeckoSession.ProgressDelegate() {
                @Override public void onPageStop(GeckoSession s, boolean success) {
                    Log.d("GalleryGeckoPlayer", "pageReady=" + success);
                }
            });
            playing.setMediaSessionDelegate(new MediaSession.Delegate() {
                @Override public void onPositionState(GeckoSession s, MediaSession media, MediaSession.PositionState position) {
                    Log.d("GalleryGeckoPlayer", "duration=" + position.duration + " position=" + position.position);
                }
            });
        }
        playing.open(runtime);
        view.setSession(playing);

        WebExtensionController controller = runtime.getWebExtensionController();
        String playback = new JSONObject(Map.of("expectedDurationMs", expectedDurationMs,
                "resumeMs", resumeMs, "resumeMedia", resumeMedia)).toString();
        controller.list().then(extensions -> {
            for (WebExtension extension : extensions) {
                if (BLOCKER.equals(extension.id) && extension.metaData.enabled) {
                    return GeckoResult.fromValue(extension);
                }
            }
            return controller.install(BLOCKER_ASSET);
        }).then(extension -> {
            if (!BLOCKER.equals(extension.id) || !extension.metaData.enabled) {
                throw new IllegalStateException("Blocker unavailable");
            }
            return controller.setAllowedInPrivateBrowsing(extension, true);
        }).then(extension -> controller.ensureBuiltIn("resource://android/assets/player-resolution/", OBSERVER))
                .then(observer -> controller.setAllowedInPrivateBrowsing(observer, true)).accept(observer -> {
            if (session != playing) return;
            if (diagnostics) Log.d("GalleryGeckoPlayer", "observer=" + observer.metaData.version);
            playing.getWebExtensionController().setMessageDelegate(observer, new WebExtension.MessageDelegate() {
                @Override public GeckoResult<Object> onMessage(String channel, Object value,
                        WebExtension.MessageSender sender) {
                    if (session != playing || !sender.isTopLevel() || !sameVideoPage(requestedPage, sender.url)
                            || !(value instanceof JSONObject)) {
                        if (diagnostics) Log.d("GalleryGeckoPlayer", "control message did not match this page");
                        return GeckoResult.fromValue(null);
                    }
                    JSONObject message = (JSONObject) value;
                    if (erome && message.optBoolean("unavailable")) {
                        events.failed();
                        return GeckoResult.fromValue(null);
                    }
                    if (diagnostics && erome && message.has("mediaError")) {
                        Log.d("GalleryGeckoPlayer", "mediaError=" + message.optInt("mediaError"));
                    }
                    reportResolution(message);
                    if (!ready && message.optBoolean("focused")) {
                        ready = true;
                        view.setAlpha(1f);
                        if (diagnostics) Log.d("GalleryGeckoPlayer", "player focused");
                        if (diagnostics && erome) {
                            Log.d("GalleryGeckoPlayer", "nativePlayers=" + message.optInt("nativePlayers"));
                        }
                    }
                    int position = message.optInt("positionMs", -1);
                    int duration = message.optInt("durationMs", 0);
                    if (diagnostics && duration != observedDuration) {
                        observedDuration = duration;
                        Log.d("GalleryGeckoPlayer", "observedDuration=" + duration + " expected=" + expectedDurationMs);
                    }
                    String media = message.optString("media");
                    boolean valid = erome ? media.matches("[A-Za-z0-9_-]{1,64}")
                            : expectedDurationMs > 0 && Math.abs((long) duration - expectedDurationMs) <= 2000;
                    if (ready && valid && duration <= 86_400_000 && position >= 5000 && position <= duration) {
                        if (diagnostics) Log.d("GalleryGeckoPlayer", "checkpoint=" + position + "ms");
                        events.progress(position, duration, erome ? media : "");
                    }
                    return GeckoResult.fromValue(playback);
                }
            }, "resolution");
            playing.loadUri(page);
            new Handler(Looper.getMainLooper()).postDelayed(() -> {
                if (session == playing && !ready) events.failed();
            }, 20_000);
        }, error -> {
            Log.w("GalleryGeckoPlayer", "Player startup failed (" + error.getClass().getSimpleName() + ")");
            if (session == playing) events.failed();
        });
    }

    @Override public View view() { return view; }

    private static boolean sameVideoPage(Uri expected, String url) {
        if (url == null) return false;
        Uri page = Uri.parse(url);
        if (!"https".equals(page.getScheme()) || !expected.getHost().equals(page.getHost())
                || page.getUserInfo() != null || (page.getPort() != -1 && page.getPort() != 443)) return false;
        if ("www.erome.com".equals(expected.getHost())) {
            return expected.getEncodedPath().equals(page.getEncodedPath()) && page.getEncodedQuery() == null;
        }
        return "/view_video.php".equals(page.getPath()) && page.getQueryParameters("viewkey").size() == 1
                && expected.getQueryParameter("viewkey").equals(page.getQueryParameter("viewkey"));
    }

    private void reportResolution(JSONObject message) {
        int width = message.optInt("width");
        int height = message.optInt("height");
        if (width > 0 && height > 0 && width <= 16384 && height <= 16384) {
            String current = width + " × " + height;
            if (diagnostics && !current.equals(resolution)) Log.d("GalleryGeckoPlayer", "resolution=" + current);
            resolution = current;
        }
    }

    @Override public void exitFullscreen() { if (session != null) session.exitFullScreen(); }

    @Override public void close() {
        GeckoSession closing = session;
        session = null;
        if (view != null) view.releaseSession();
        if (closing != null && closing.isOpen()) closing.close();
    }

    private static String mediaConfiguration(Activity activity, File profile) {
        File config = new File(profile, "media.yaml");
        try (InputStream in = activity.getAssets().open("official-gecko-media.yaml");
                FileOutputStream out = new FileOutputStream(config)) {
            android.os.FileUtils.copy(in, out);
        } catch (IOException error) {
            throw new IllegalStateException("Video decoder configuration unavailable", error);
        }
        return config.getAbsolutePath();
    }
}
