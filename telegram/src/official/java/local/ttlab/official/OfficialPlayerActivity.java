package local.ttlab.official;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Insets;
import android.os.Bundle;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.PopupMenu;

public final class OfficialPlayerActivity extends Activity {
    private static boolean profileInitialized;
    private FrameLayout root;
    private LinearLayout stage;
    private View toolbar;
    private View exitFullscreen;
    private WebView player;
    private OfficialVideoSurface gecko;
    private boolean geckoFullscreen;
    private View fullscreen;
    private WebChromeClient.CustomViewCallback fullscreenCallback;
    private String embed;
    private String watchPage;
    private String videoId;
    private boolean erome;
    private boolean immersive;
    private android.os.Messenger desktopOwner;
    private long approvedUntil;
    private boolean resumed;
    private final android.os.Handler desktopHandler = new android.os.Handler(android.os.Looper.getMainLooper());
    private final android.os.Messenger replies = new android.os.Messenger(
            new android.os.Handler(android.os.Looper.getMainLooper(), response -> {
                if (response.what != 1 || !onDesktopDisplay()) {
                    closeDesktop();
                } else if (resumed && !isFinishing() && !isDestroyed()) {
                    approvedUntil = android.os.SystemClock.elapsedRealtime() + 2500;
                    getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
                }
                return true;
            }));

    private boolean onDesktopDisplay() {
        android.view.Display display = getDisplay();
        return desktopOwner != null && display != null && display.isValid() && display.getDisplayId() > 0
                && (display.getFlags() & android.view.Display.FLAG_PRESENTATION) != 0
                && "scrcpy".equals(display.getName())
                && !getSystemService(android.app.KeyguardManager.class).isDeviceLocked();
    }

    private void closeDesktop() {
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        desktopHandler.removeCallbacksAndMessages(null);
        finish();
    }

    private void checkDesktop() {
        if (!resumed || isFinishing()) return;
        if (!onDesktopDisplay() || android.os.SystemClock.elapsedRealtime() > approvedUntil) {
            closeDesktop();
            return;
        }
        android.os.Message check = android.os.Message.obtain(null, 1, getDisplay().getDisplayId(), 0);
        check.replyTo = replies;
        try { desktopOwner.send(check); }
        catch (android.os.RemoteException disconnected) { closeDesktop(); return; }
        desktopHandler.postDelayed(this::checkDesktop, 750);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        videoId = getIntent().getStringExtra("video");
        String source = getIntent().getStringExtra("official_site");
        erome = "erome".equals(source);
        if (!OfficialCatalogueProvider.allowedCaller(this, getCallingPackage())
                || !OfficialCatalogueProvider.videoId(videoId) || (source != null && !erome)) {
            finish();
            return;
        }
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE
                | WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        getWindow().setHideOverlayWindows(true);
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            desktopOwner = getIntent().getParcelableExtra("gallery-desktop-player", android.os.Messenger.class);
            if (desktopOwner != null) setRecentsScreenshotEnabled(false);
        }
        embed = "https://www.pornhub.com/embed/" + videoId;
        watchPage = erome ? EromeCatalogue.SITE + "/a/" + videoId
                : "https://www.pornhub.com/view_video.php?viewkey=" + videoId;
        root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        root.setOnApplyWindowInsetsListener((view, windowInsets) -> {
            Insets bars = windowInsets.getInsets(WindowInsets.Type.systemBars());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return windowInsets;
        });
        stage = new LinearLayout(this);
        stage.setOrientation(LinearLayout.VERTICAL);
        toolbar = videoControls();
        stage.addView(toolbar, new LinearLayout.LayoutParams(-1, dp(48)));
        root.addView(stage, new FrameLayout.LayoutParams(-1, -1));
        Button exit = new Button(this, null, android.R.attr.borderlessButtonStyle);
        exit.setText("×");
        exit.setTextSize(25);
        exit.setTextColor(Color.WHITE);
        exit.setBackgroundColor(0x99000000);
        exit.setContentDescription(label("Exit full screen", "Salir de pantalla completa"));
        exit.setOnClickListener(view -> restoreScreenMode());
        exit.setVisibility(View.GONE);
        exitFullscreen = exit;
        root.addView(exitFullscreen, new FrameLayout.LayoutParams(dp(48), dp(48), Gravity.TOP | Gravity.END));
        setContentView(root);
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::exitPlayer);
        }
        if (!openGecko()) {
            if (erome) showPlayerError();
            else openWebView();
        }
    }

    private boolean openGecko() {
        ClassLoader engineLoader = getClassLoader();
        try {
            engineLoader = GeckoPayload.loader(getApplicationInfo(), getClassLoader());
            if (engineLoader != getClassLoader()) GeckoPayload.addResources(this);
            Class<?> engine = Class.forName("local.ttlab.official.GeckoVideoSurface", true, engineLoader);
            gecko = engine.asSubclass(OfficialVideoSurface.class).getDeclaredConstructor().newInstance();
            int duration = getIntent().getIntExtra("duration_ms", 0);
            int expected = duration > 0 && duration <= 86_400_000 ? duration : 0;
            int saved = getIntent().getIntExtra("resume_ms", 0);
            String media = getIntent().getStringExtra("resume_media");
            String resumeMedia = erome && OfficialCatalogueProvider.videoId(media) ? media : "";
            int resume = saved >= 5000 && saved < expected - 2000 && (!erome || !resumeMedia.isEmpty()) ? saved : 0;
            gecko.start(this, watchPage, expected, resume, resumeMedia, new OfficialVideoSurface.Events() {
                @Override public void fullscreen(boolean active) {
                    geckoFullscreen = active;
                    updateScreenMode();
                }
                @Override public void progress(int positionMs, int durationMs, String mediaId) {
                    if (!isFinishing() && !isDestroyed()) {
                        Intent result = new Intent().putExtra("video", videoId)
                                .putExtra("position_ms", positionMs).putExtra("duration_ms", durationMs);
                        if (erome) result.putExtra("official_site", "erome").putExtra("media", mediaId);
                        setResult(RESULT_OK, result);
                    }
                }
                @Override public void failed() { showPlayerError(); }
            });
            stage.addView(gecko.view(), new LinearLayout.LayoutParams(-1, 0, 1));
            updateScreenMode();
            return true;
        } catch (ClassNotFoundException webViewBuild) {
            if (engineLoader == getClassLoader()) return false;
            reportGeckoError(webViewBuild);
            return true;
        } catch (ReflectiveOperationException | java.io.IOException | LinkageError | RuntimeException error) {
            reportGeckoError(error);
            return true;
        }
    }

    private void reportGeckoError(Throwable error) {
        if ((getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            android.util.Log.w("GalleryGeckoPlayer", "Player could not open", error);
        } else {
            android.util.Log.w("GalleryGeckoPlayer", "Player could not open (" + error.getClass().getSimpleName() + ")");
        }
        showPlayerError();
    }

    private void showPlayerError() {
        if (isFinishing() || isDestroyed()) return;
        if (gecko != null) gecko.close();
        geckoFullscreen = false;
        updateScreenMode();
        Button error = new Button(this, null, android.R.attr.borderlessButtonStyle);
        error.setText(erome ? label("Public album unavailable. Return to Gallery", "Álbum público no disponible. Volver a la Galería")
                : label("Player unavailable. Open compatibility mode without ad blocking",
                        "Reproductor no disponible. Abrir modo compatible sin bloqueo de anuncios"));
        error.setAllCaps(false);
        error.setTextColor(Color.WHITE);
        error.setGravity(Gravity.CENTER);
        error.setOnClickListener(view -> {
            if (erome) {
                finish();
                return;
            }
            stage.removeView(view);
            gecko = null;
            updateScreenMode();
            openWebView();
        });
        if (stage.getChildCount() > 1) stage.removeViewAt(1);
        stage.addView(error, new LinearLayout.LayoutParams(-1, 0, 1));
    }

    private void openWebView() {
        if (!profileInitialized) {
            WebView.setDataDirectorySuffix("official-video");
            profileInitialized = true;
        }
        player = new WebView(this);
        player.setBackgroundColor(Color.BLACK);
        WebSettings settings = player.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setCacheMode(WebSettings.LOAD_NO_CACHE);
        player.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String scheme = request.getUrl().getScheme();
                return request.isForMainFrame() ? !embed.equals(request.getUrl().toString())
                        : !"https".equals(scheme) && !"blob".equals(scheme);
            }

            @Override public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
                stage.removeView(view);
                player = null;
                view.destroy();
                finish();
                return true;
            }
        });
        player.setWebChromeClient(new WebChromeClient() {
            @Override public void onShowCustomView(View view, CustomViewCallback callback) {
                if (fullscreen != null) {
                    callback.onCustomViewHidden();
                    return;
                }
                fullscreen = view;
                fullscreenCallback = callback;
                root.addView(view, new FrameLayout.LayoutParams(-1, -1));
                updateScreenMode();
            }

            @Override public void onHideCustomView() {
                closeFullscreen();
            }
        });
        stage.addView(player, new LinearLayout.LayoutParams(-1, 0, 1));
        player.loadUrl(embed);
    }

    private View videoControls() {
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        Button menu = new Button(this, null, android.R.attr.borderlessButtonStyle);
        menu.setText("⋮");
        menu.setTextSize(24);
        menu.setTextColor(Color.WHITE);
        menu.setContentDescription(label("Video options", "Opciones de video"));
        menu.setOnClickListener(this::showOptions);
        row.addView(menu, new LinearLayout.LayoutParams(dp(48), dp(48)));
        return row;
    }

    private void showOptions(View anchor) {
        boolean landscape = getResources().getConfiguration().orientation == Configuration.ORIENTATION_LANDSCAPE;
        PopupMenu menu = new PopupMenu(this, anchor);
        menu.getMenu().add(0, 1, 0, landscape
                ? label("Rotate to portrait", "Girar a vertical")
                : label("Rotate to landscape", "Girar a horizontal"));
        if (getRequestedOrientation() != ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED) {
            menu.getMenu().add(0, 2, 0, label("Use device orientation", "Usar orientación del dispositivo"));
        }
        menu.getMenu().add(0, 3, 0, label("Full screen", "Pantalla completa"));
        menu.getMenu().add(0, 4, 0, label("Video quality", "Calidad del video"));
        menu.getMenu().add(0, 5, 0, label("Back to gallery", "Volver a la galería"));
        menu.setOnMenuItemClickListener(item -> {
            switch (item.getItemId()) {
                case 1:
                    setRequestedOrientation(landscape ? ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
                            : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
                    return true;
                case 2:
                    setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
                    return true;
                case 3:
                    immersive = true;
                    updateScreenMode();
                    return true;
                case 4:
                    showQuality();
                    return true;
                case 5:
                    finish();
                    return true;
                default:
                    return false;
            }
        });
        menu.show();
    }

    private void showQuality() {
        WebView view = player;
        if (view == null || !embed.equals(view.getUrl())) return;
        view.evaluateJavascript("(()=>{const v=document.querySelector('#player video');"
                + "return v?.videoWidth&&v.videoHeight ? v.videoWidth+' × '+v.videoHeight : null})()", result -> {
            if (isFinishing() || isDestroyed() || player != view || !embed.equals(view.getUrl())) return;
            showQualityDetails(result != null && result.matches("\"[1-9][0-9]{0,4} × [1-9][0-9]{0,4}\"")
                    ? result.substring(1, result.length() - 1) : null);
        });
    }

    private void showQualityDetails(String size) {
        String resolution = size == null ? label("The resolution appears once playback starts.",
                "La resolución aparece al empezar a reproducir.")
                : label("Current resolution", "Resolución actual") + " · " + size;
        String details = label("When the official player offers several qualities, choose one from its controls.",
                "Cuando el reproductor oficial ofrece varias calidades, puedes elegir desde sus controles.");
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle(label("Video quality", "Calidad del video"))
                .setMessage(resolution + "\n\n" + details).setPositiveButton(android.R.string.ok, null).create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.getWindow().setHideOverlayWindows(true);
        dialog.show();
    }

    private void updateScreenMode() {
        boolean active = immersive || fullscreen != null || geckoFullscreen;
        toolbar.setVisibility(active || gecko != null || erome ? View.GONE : View.VISIBLE);
        exitFullscreen.setVisibility(active && gecko == null ? View.VISIBLE : View.GONE);
        if (active && gecko == null) exitFullscreen.bringToFront();
        WindowInsetsController controller = getWindow().getInsetsController();
        if (controller == null) return;
        if (active) {
            controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            controller.hide(WindowInsets.Type.systemBars());
        } else {
            controller.show(WindowInsets.Type.systemBars());
        }
    }

    private String label(String english, String spanish) {
        return "es".equals(getResources().getConfiguration().getLocales().get(0).getLanguage()) ? spanish : english;
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    private void closeFullscreen() {
        if (fullscreen == null) return;
        root.removeView(fullscreen);
        fullscreen = null;
        WebChromeClient.CustomViewCallback callback = fullscreenCallback;
        fullscreenCallback = null;
        callback.onCustomViewHidden();
        updateScreenMode();
    }

    private void exitPlayer() {
        if (fullscreen != null || immersive || geckoFullscreen) restoreScreenMode();
        else finish();
    }

    private void restoreScreenMode() {
        immersive = false;
        if (geckoFullscreen && gecko != null) {
            geckoFullscreen = false;
            gecko.exitFullscreen();
        }
        if (fullscreen != null) closeFullscreen();
        else updateScreenMode();
    }

    // API 31–32 have no OnBackInvokedDispatcher. API 33+ registers exitPlayer in onCreate.
    @android.annotation.SuppressLint("GestureBackNavigation")
    @Override public void onBackPressed() {
        exitPlayer();
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        if (desktopOwner != null) {
            approvedUntil = android.os.SystemClock.elapsedRealtime() + 2500;
            checkDesktop();
        }
        if (player != null) player.onResume();
    }

    @Override protected void onPause() {
        resumed = false;
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        desktopHandler.removeCallbacksAndMessages(null);
        if (player != null) player.onPause();
        super.onPause();
    }

    @Override protected void onStop() {
        super.onStop();
        finish();
    }

    @Override protected void onDestroy() {
        closeFullscreen();
        if (gecko != null) gecko.close();
        if (player != null) {
            stage.removeView(player);
            player.stopLoading();
            player.clearCache(true);
            player.destroy();
        }
        super.onDestroy();
    }
}
