package local.ttlab.gallery;

import android.app.Instrumentation;
import android.content.Context;
import android.content.ContextWrapper;
import android.graphics.Bitmap;
import android.os.Bundle;
import java.io.*;
import java.util.Arrays;
import java.util.Collections;

/** Run each phase in a fresh process on the dedicated recovery test app only. */
public final class GalleryChecks extends Instrumentation {
    private Bundle args;
    private static final String SEARCH = "[{\"name\":\"Sea\",\"tags\":\"ocean\"}]";
    private static final String REVISION = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    private static final char[] PHRASE = "Synthetic backup for test 2026!".toCharArray();

    @Override public void onCreate(Bundle parameters) {
        args = parameters;
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        try {
            Context target = getTargetContext();
            String key = SourceId.require(args.getString("source"));
            String phase = args.getString("phase"), run = args.getString("run");
            check(target.getPackageName().equals("local.ttlab.gallery.recoveryqa"));
            check(run != null && run.matches("[a-f0-9]{8,32}"));
            File base = new File(target.getNoBackupFilesDir(), run + "-" + key);
            File dir = new File(base, phase.equals("export") ? "origin" : "destination");
            Context context = new ContextWrapper(target) {
                @Override public Context getApplicationContext() { return this; }
                @Override public File getNoBackupFilesDir() { return dir; }
                @Override public File getDatabasePath(String name) { return new File(dir, "db/" + name); }
                @Override public android.content.SharedPreferences getSharedPreferences(String name, int mode) {
                    return super.getSharedPreferences(run + "-" + key + "-" + dir.getName() + "-" + name, mode);
                }
            };
            // Instrumentation starts before Application.onCreate may have initialized the real app directory.
            runOnMainSync(() -> StrictVault.initialize(context));
            if ("unlock".equals(phase)) {
                check(StrictVault.locked());
                StrictVault.install(StrictVault.unlock(context, PHRASE));
                StrictVault.migrate(context);
            }
            State state = State.get(context, key);
            State.unlocked = true;
            File backup = new File(base, "test.ttbackup");
            if (phase.equals("export")) {
                state.securityVault.secret("pin", PinHash.create("351792".toCharArray()));
                seed(state);
                try (OutputStream out = new FileOutputStream(backup)) {
                    GalleryBackup.export(context, state, out, PHRASE, (message, n) -> {});
                }
            } else if (phase.equals("stage")) {
                if (!key.equals("tato")) state.securityVault.secret("pin", PinHash.create("875926".toCharArray()));
                try (InputStream in = new FileInputStream(backup)) {
                    GalleryBackup.stage(context, state, in, PHRASE, (message, n) -> {});
                }
                check(GalleryBackup.hasReady(context));
                if (WebSource.GELBOORU.equals(key) && args.getString("legacy", "").equals("yes")) {
                    // Emulate a stage left by 2.44. It had a ready marker and no preferences.
                    File prefs = new File(dir, "restore-stage-web-gelbooru/vault/ui-state.secret");
                    check(prefs.delete());
                    state.preferences.edit().putString("web-home-tags", "existing")
                            .putString(WebSavedSearches.KEY, SEARCH).apply();
                }
            } else {
                check(!GalleryBackup.hasReady(context));
                check(!new File(dir, "restore-old-" + SourceId.vault(key)).exists());
                check(!new File(dir, "restore-stage" + SourceId.suffix(key)).exists());
                check(PinHash.matches((key.equals("tato") ? "351792" : "875926").toCharArray(),
                        state.securityVault.secret("pin")));
                verify(state, args.getString("legacy", "").equals("yes"));
                if (phase.equals("publish")) {
                    if (SourceId.local(key)) {
                        // Simulate a completed old restore plus an interrupted, uncommitted stage.
                        check(new File(dir, "restore-old-vault-local/cache").mkdirs());
                        check(new File(dir, "restore-stage-local/vault").mkdirs());
                        GalleryBackup.finishRestore(context);
                        verify(state, false);
                    }
                    StrictVault.configure(context, PHRASE);
                }
                else {
                    check("unlock".equals(phase));
                    StrictVault.clearSession();
                    check(StrictVault.locked());
                    try { state.vault.databaseKey(); throw new AssertionError("Unlocked database key"); }
                    catch (SecurityException expected) { /* Locked. */ }
                }
            }
            result.putString("check", "PASS " + key + " " + phase);
            finish(-1, result);
        } catch (Throwable failure) {
            result.putString("check", "FAIL " + android.util.Log.getStackTraceString(failure));
            finish(0, result);
        }
    }

    private static byte[] fixture(Bitmap.CompressFormat format) {
        Bitmap image = Bitmap.createBitmap(48, 48, Bitmap.Config.ARGB_8888);
        image.eraseColor(0xff4572aa);
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        check(image.compress(format, 90, bytes));
        image.recycle();
        return bytes.toByteArray();
    }

    private static void seed(State state) throws Exception {
        if (SourceId.local(state.key)) {
            byte[] png = fixture(Bitmap.CompressFormat.PNG);
            LocalFiles.add(state, new ByteArrayInputStream(png), "sample.png", "image/png", png.length,
                    () -> false, n -> {});
        } else if (SourceId.web(state.key)) {
            state.preferences.edit().putString(WebSavedSearches.KEY, SEARCH).putString("web-home-tags", "sea").apply();
            if (WebSource.KEY.equals(state.key)) state.library.put(Collections.singletonList(
                    new Item(7, 1, "sample", "image/png", 0, 10, 48, 48, 0, REVISION)));
        } else {
            if (state.key.equals("telegram"))
                state.vault.secret("source-account", REVISION.getBytes(java.nio.charset.StandardCharsets.US_ASCII));
            state.library.db.execSQL("INSERT INTO channels(id,title) VALUES(1,'Test')");
            Item video = new Item(7, 1, "sample", "video/mp4", 100, 10, 48, 48, 20, REVISION);
            state.library.put(Collections.singletonList(video));
            verifySeparateScreens(state.library, video);
            state.library.chatFolders.pin(1, true);
            check(state.library.saveCover(video, fixture(Bitmap.CompressFormat.JPEG)));
            if (state.key.equals("tato")) {
                OfficialLibrary videos = new OfficialLibrary();
                check(videos.save(new OfficialLibrary.Video("clip", "Test", 60, "")));
                videos.record("clip", 20000, 60000);
                videos.write(state.vault, true);
                videos.write(state.vault, false);
            }
        }
    }

    private static void verify(State state, boolean legacy) throws Exception {
        if (SourceId.local(state.key)) {
            Item item = state.library.get(1, 1);
            check(Arrays.equals(fixture(Bitmap.CompressFormat.PNG), state.vault.get("media/" + item.cacheKey() + "/0")));
        } else if (SourceId.web(state.key)) {
            check(SEARCH.equals(state.preferences.getString(WebSavedSearches.KEY, "")));
            check((legacy ? "existing" : "sea").equals(state.preferences.getString("web-home-tags", "")));
            if (WebSource.KEY.equals(state.key)) check(state.library.get(1, 7).size == 0);
            else check(GalleryBackup.empty(state.library));
        } else {
            check(GalleryBackup.exists(state.library, "SELECT 1 FROM pinned_chats WHERE channel=1", null));
            check(Arrays.equals(fixture(Bitmap.CompressFormat.JPEG), state.library.cover(state.library.get(1, 7))));
            if (state.key.equals("tato")) for (boolean erome : new boolean[]{false, true}) {
                OfficialLibrary videos = OfficialLibrary.read(state.vault, erome);
                check(videos.saved.containsKey("clip") && videos.resume("clip", 60000) == 20000);
            }
        }
    }

    private static void verifySeparateScreens(Library library, Item video) {
        MediaFilter phone = new MediaFilter();
        MediaFilter desktop = phone.copy();
        desktop.desktop = true;
        library.saveViewport(false, phone.key(), video, 0, -11);
        library.saveViewport(true, desktop.key(), video, 0, -29);
        check(library.viewport(false, phone).top == -11);
        check(library.viewport(true, desktop).top == -29);

        library.savePlayback(video, 5000, 20000, false, false);
        phone.collection = desktop.collection = 3;
        check(library.count(phone) == 1 && library.count(desktop) == 0);
        library.savePlayback(video, 12000, 20000, false, true);
        check(library.page(desktop.copy(), 0, 1).get(0).positionMs == 12000);
        check(library.page(phone, 0, 1).get(0).positionMs == 5000);
        library.savePlayback(video, 0, 20000, true, true);
        check(library.count(phone) == 1 && library.count(desktop) == 0);
        check(!library.flags(video).completed && library.flags(video, true).completed);
    }

    private static void check(boolean value) {
        if (!value) throw new AssertionError();
    }
}
