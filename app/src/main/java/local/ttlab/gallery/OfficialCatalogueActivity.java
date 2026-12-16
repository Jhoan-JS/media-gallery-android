package local.ttlab.gallery;

import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.net.Uri;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.SystemClock;
import android.text.InputFilter;
import android.text.TextUtils;
import android.util.LruCache;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.AbsListView;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.GridView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;

import local.ttlab.gallery.OfficialLibrary.Place;
import local.ttlab.gallery.OfficialLibrary.Video;

public final class OfficialCatalogueActivity extends SecureActivity {
    private static final String[] CATEGORIES = {"all", "straight", "gay", "transgender"};
    private static final String[] EROME_CATEGORIES = {"all", "straight", "trans", "gay", "hentai"};
    private static final String CATEGORY_SETTING = "official-category";
    private static final String FEED_SETTING = "official-feed";
    private static final String CONNECTOR = BuildConfig.ISOLATED_CLIENT
            ? BuildConfig.ISOLATED_HOST : BuildConfig.TELEGRAM_PACKAGE;
    private static final String AUTHORITY = CONNECTOR + ".official.catalogue";
    private static final Uri BASE = Uri.parse("content://" + AUTHORITY);
    private static final String PLAYER = "local.ttlab.official.OfficialPlayerActivity";
    private static final int PLAYBACK = 1;
    private static final ExecutorService storage = Executors.newSingleThreadExecutor();
    private final List<Video> videos = new ArrayList<>();
    private final Set<String> seen = new HashSet<>();
    private final ExecutorService catalogue = Executors.newSingleThreadExecutor();
    private final ExecutorService images = Executors.newFixedThreadPool(3);
    private final Set<String> loadingImages = new HashSet<>();
    private final Map<String, Integer> imageAttempts = new HashMap<>();
    private final Map<String, Long> retryImagesAt = new HashMap<>();
    private final Runnable imagePump = this::loadVisibleImages;
    private final LruCache<String, Bitmap> thumbnails = new LruCache<>(8 * 1024 * 1024) {
        @Override protected int sizeOf(String key, Bitmap image) { return image.getAllocationByteCount(); }
    };
    private GalleryGridView grid;
    private Tiles tiles;
    private EditText entry;
    private TextView status;
    private Button loadMore;
    private Button filters;
    private Button categoryButton;
    private Button savedTab;
    private LinearLayout searchRow, filterRow;
    private String term = "";
    private String order = "relevance";
    private int durationFilter;
    private int category;
    private boolean categoryReady;
    private boolean readingCategory;
    private int nextPage = 1;
    private boolean more = true;
    private boolean failed;
    private boolean resumePage;
    private int duplicatePages;
    private int savedRevision;
    private CancellationSignal request;
    private OfficialFeed feed = new OfficialFeed();
    private OfficialLibrary library = new OfficialLibrary();
    private Place restoring;
    private boolean showingSaved;
    private boolean erome;
    private boolean eromeAccepted;
    private boolean desktopNavigation;
    private Uri sourceBase;

    static void sourceLink(SecureActivity activity, LinearLayout rows, Runnable before) {
        GalleryWorkspace.link(activity, rows, "Pornhub", activity.getString(R.string.official_source_detail), () -> {
            before.run();
            activity.startActivity(activity.sourceIntent(OfficialCatalogueActivity.class));
        });
        GalleryWorkspace.link(activity, rows, "Erome", activity.getString(R.string.official_erome_source_detail), () -> {
            before.run();
            activity.startActivity(activity.sourceIntent(OfficialCatalogueActivity.class).putExtra("official_site", "erome"));
        });
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (state == null) return;
        desktopNavigation = DesktopSharing.isDesktop(this);
        erome = "erome".equals(getIntent().getStringExtra("official_site"));
        sourceBase = erome ? BASE.buildUpon().appendPath("erome").build() : BASE;
        LinearLayout page = GalleryWorkspace.page(this);
        LinearLayout header = GalleryWorkspace.toolbar(this, erome ? "Erome" : "Pornhub", null, null);
        savedTab = GalleryUi.button(this, getString(R.string.lib_saved), false);
        savedTab.setEnabled(false);
        savedTab.setOnClickListener(view -> showSaved(!showingSaved));
        header.addView(savedTab);
        Button close = GalleryUi.button(this, getString(R.string.lib_close), false);
        close.setOnClickListener(view -> finish());
        header.addView(close);
        page.addView(header);

        LinearLayout search = searchRow = new LinearLayout(this);
        search.setPadding(dp(12), 0, dp(12), 0);
        entry = new EditText(this);
        entry.setSingleLine(true);
        entry.setSaveEnabled(false);
        entry.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        entry.setFilters(new InputFilter[]{new InputFilter.LengthFilter(120)});
        entry.setImeOptions(EditorInfo.IME_ACTION_SEARCH | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        entry.setHint(erome ? R.string.official_erome_search_hint : R.string.official_search_hint);
        entry.setText(term);
        search.addView(entry, new LinearLayout.LayoutParams(0, dp(52), 1));
        Button searchButton = GalleryUi.button(this, getString(R.string.official_search), false);
        searchButton.setOnClickListener(view -> submit());
        search.addView(searchButton);
        entry.setOnEditorActionListener((field, action, event) -> {
            if (action != EditorInfo.IME_ACTION_SEARCH) return false;
            submit();
            return true;
        });
        page.addView(search);

        filterRow = new LinearLayout(this);
        filterRow.setPadding(dp(12), 0, dp(12), 0);
        categoryButton = GalleryUi.button(this, categoryTitle(), false);
        categoryButton.setEnabled(false);
        categoryButton.setOnClickListener(view -> chooseCategory());
        filterRow.addView(categoryButton, new LinearLayout.LayoutParams(0, dp(48), 1));
        filters = GalleryUi.button(this, getString(R.string.lib_filters), false);
        filters.setOnClickListener(view -> showFilters());
        filterRow.addView(filters, new LinearLayout.LayoutParams(0, dp(48), 1));
        page.addView(filterRow);

        grid = new GalleryGridView(this);
        grid.setSaveEnabled(false);
        grid.setNumColumns(GridView.AUTO_FIT);
        grid.setColumnWidth(dp(150));
        grid.setStretchMode(GridView.STRETCH_COLUMN_WIDTH);
        grid.setHorizontalSpacing(dp(6));
        grid.setVerticalSpacing(dp(6));
        grid.setPadding(dp(10), dp(4), dp(10), dp(6));
        tiles = new Tiles();
        grid.setAdapter(tiles);
        grid.setOnItemClickListener((parent, view, position, id) -> play(tiles.getItem(position), true));
        grid.setOnItemLongClickListener((parent, view, position, id) -> {
            videoActions(tiles.getItem(position));
            return true;
        });
        grid.setOnScrollListener(new AbsListView.OnScrollListener() {
            @Override public void onScrollStateChanged(AbsListView view, int state) {
                if (state == SCROLL_STATE_TOUCH_SCROLL) restoring = null;
                if (state == SCROLL_STATE_IDLE) rememberPlace();
            }
            @Override public void onScroll(AbsListView view, int first, int visible, int total) {
                scheduleImages(0);
                if (!showingSaved && restoring == null && !failed
                        && total > 0 && visible > 0 && first > 0 && first + visible >= total - 6) {
                    grid.post(OfficialCatalogueActivity.this::load);
                }
            }
        });
        page.addView(grid, new LinearLayout.LayoutParams(-1, 0, 1));
        status = text("", 14, getColor(R.color.gallery_muted));
        status.setPadding(dp(16), dp(4), dp(16), dp(4));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        page.addView(status);
        loadMore = GalleryUi.button(this, getString(erome ? R.string.official_erome_more : R.string.official_more), false);
        loadMore.setOnClickListener(view -> load());
        page.addView(loadMore);
        page.setFocusableInTouchMode(true);
        content(page);
        page.requestFocus();
        updateFooter();
    }

    private void submit() {
        if (!GalleryWorkspace.usable(this) || !categoryReady) return;
        term = entry.getText().toString().trim();
        if (feed.enabled && !term.isEmpty()) {
            feed.learn(term, 2);
            saveFeed();
        }
        getSystemService(InputMethodManager.class).hideSoftInputFromWindow(entry.getWindowToken(), 0);
        entry.clearFocus();
        reload();
    }

    private void reload() {
        cancel();
        videos.clear();
        seen.clear();
        nextPage = 1;
        duplicatePages = 0;
        resumePage = false;
        imageAttempts.clear();
        retryImagesAt.clear();
        more = true;
        failed = false;
        restoring = null;
        rebuild(false);
        rememberPlace(new Place(term, order, durationFilter, category, "", 0, 0, 1));
        load();
    }

    private void showFilters() {
        if (!GalleryWorkspace.usable(this) || !categoryReady) return;
        String[] labels = getResources().getStringArray(erome ? R.array.official_erome_filters : R.array.official_filter_options);
        new SecureDialogs.Builder(this).setTitle(R.string.lib_filters).setItems(labels, (dialog, choice) -> {
            if (choice == labels.length - 1) {
                showFeedSettings();
                return;
            }
            if (choice <= 1) {
                String selected = choice == 0 ? "relevance" : "newest";
                if (!order.equals(selected)) {
                    order = selected;
                    reload();
                }
            } else {
                durationFilter = choice - 2;
                restoring = null;
                rebuild(false);
                rememberPlace(new Place(term, order, durationFilter, category, "", 0, 0, 1));
            }
            updateFooter();
        }).show();
    }

    private void showFeedSettings() {
        if (!categoryReady) return;
        new SecureDialogs.Builder(this).setTitle(R.string.official_for_you)
                .setMessage(R.string.official_for_you_description)
                .setPositiveButton(feed.enabled ? R.string.official_feed_off : R.string.official_feed_on, (dialog, which) -> {
                    feed.enabled = !feed.enabled;
                    saveFeed();
                    if (term.isEmpty()) reload();
                }).setNeutralButton(R.string.official_feed_clear, (dialog, which) -> {
                    new SecureDialogs.Builder(this).setMessage(R.string.official_feed_confirm)
                            .setNegativeButton(android.R.string.cancel, null)
                            .setPositiveButton(R.string.official_feed_clear, (confirm, answer) -> {
                                boolean enabled = feed.enabled;
                                feed = new OfficialFeed();
                                feed.enabled = enabled;
                                saveFeed();
                                if (term.isEmpty()) reload();
                            }).show();
                }).setNegativeButton(android.R.string.cancel, null).show();
    }

    private void saveFeed() {
        State origin = state;
        byte[] snapshot = feed.encode();
        origin.database.execute(() -> {
            try {
                origin.securityVault.secret(navigationSecret(erome ? "erome-feed" : FEED_SETTING), snapshot);
            } catch (Exception failure) {
                runOnUiThread(() -> {
                    if (GalleryWorkspace.usable(this)) android.widget.Toast.makeText(this,
                            R.string.official_feed_save_error, android.widget.Toast.LENGTH_SHORT).show();
                });
            } finally {
                java.util.Arrays.fill(snapshot, (byte) 0);
            }
        });
    }

    private String navigationSecret(String name) {
        return desktopNavigation ? name + "-desk" : name;
    }

    private String categoryTitle() {
        int labels = erome ? R.array.official_erome_categories : R.array.official_categories;
        return getString(R.string.official_category, getResources().getStringArray(labels)[category]);
    }

    private void chooseCategory() {
        if (!GalleryWorkspace.usable(this) || !categoryReady) return;
        int labels = erome ? R.array.official_erome_categories : R.array.official_categories;
        new SecureDialogs.Builder(this).setTitle(erome ? R.string.official_erome_categories_title : R.string.official_categories_title)
                .setSingleChoiceItems(labels, category, (dialog, selection) -> {
                    dialog.dismiss();
                    if (category == selection) return;
                    category = selection;
                    categoryButton.setText(categoryTitle());
                    State origin = state;
                    origin.database.execute(() -> {
                        try {
                            origin.securityVault.secret(navigationSecret(erome ? "erome-category" : CATEGORY_SETTING),
                                    new byte[]{(byte) selection});
                        } catch (Exception failure) {
                            runOnUiThread(() -> {
                                if (GalleryWorkspace.usable(this)) {
                                    android.widget.Toast.makeText(this, R.string.official_category_save_error,
                                            android.widget.Toast.LENGTH_SHORT).show();
                                }
                            });
                        }
                    });
                    reload();
                }).show();
    }

    private void startCatalogue() {
        if (grid == null || !GalleryWorkspace.usable(this)) return;
        if (categoryReady) {
            if (resumePage || videos.isEmpty() && nextPage == 1 && !failed) load();
            scheduleImages(0);
            return;
        }
        if (readingCategory) return;
        readingCategory = true;
        State origin = state;
        int categories = (erome ? EROME_CATEGORIES : CATEGORIES).length;
        storage.execute(() -> {
            int saved = 0;
            try {
                byte[] value = origin.securityVault.secret(navigationSecret(erome ? "erome-category" : CATEGORY_SETTING));
                if (value != null && value.length == 1 && value[0] >= 0 && value[0] < categories) {
                    saved = value[0];
                }
            } catch (Exception ignored) { }
            int restored = saved;
            OfficialFeed restoredFeed = new OfficialFeed();
            try { restoredFeed = OfficialFeed.decode(origin.securityVault.secret(navigationSecret(erome ? "erome-feed" : FEED_SETTING))); }
            catch (Exception ignored) { }
            OfficialFeed savedFeed = restoredFeed;
            OfficialLibrary book = new OfficialLibrary();
            try { book = OfficialLibrary.read(origin.securityVault, erome, desktopNavigation); }
            catch (Exception ignored) { }
            boolean confirmed = !erome;
            if (erome) {
                try { confirmed = origin.securityVault.secret("erome-enabled") != null; }
                catch (Exception ignored) { }
            }
            boolean ageConfirmed = confirmed;
            OfficialLibrary restoredLibrary = book;
            runOnUiThread(() -> {
                readingCategory = false;
                if (!GalleryWorkspace.usable(this)) return;
                if (!ageConfirmed && !eromeAccepted) {
                    new SecureDialogs.Builder(this).setTitle("Erome").setMessage(R.string.official_erome_age)
                            .setNegativeButton(android.R.string.cancel, (dialog, which) -> finish())
                            .setPositiveButton(R.string.official_erome_age_confirm, (dialog, which) -> {
                                eromeAccepted = true;
                                storage.execute(() -> {
                                    try { origin.securityVault.secret("erome-enabled", new byte[]{1}); }
                                    catch (Exception ignored) { }
                                });
                                startCatalogue();
                            }).setOnCancelListener(dialog -> finish()).show();
                    return;
                }
                feed = savedFeed;
                library = restoredLibrary;
                restoring = library.place;
                category = restoring == null || restoring.category >= categories ? restored : restoring.category;
                if (restoring != null) {
                    term = restoring.term;
                    order = restoring.order;
                    durationFilter = erome ? 0 : restoring.durationFilter;
                    entry.setText(term);
                }
                categoryReady = true;
                categoryButton.setText(categoryTitle());
                categoryButton.setEnabled(true);
                savedTab.setEnabled(true);
                load();
            });
        });
    }

    private void load() {
        if (!GalleryWorkspace.usable(this) || !categoryReady || showingSaved || request != null || !more) return;
        if (!connectorReady()) {
            failed = true;
            updateFooter();
            status.setText(R.string.official_connector_required);
            return;
        }
        CancellationSignal token = new CancellationSignal();
        request = token;
        resumePage = false;
        int page = nextPage;
        String requestedCategory = (erome ? EROME_CATEGORIES : CATEGORIES)[category];
        Uri uri = sourceBase.buildUpon().appendPath("search").appendQueryParameter("q", term)
                .appendQueryParameter("sort", order).appendQueryParameter("category", requestedCategory)
                .appendQueryParameter("page", Integer.toString(page)).build();
        updateFooter();
        catalogue.execute(() -> {
            List<Video> rows = new ArrayList<>();
            boolean following = false;
            boolean error = true;
            boolean incompatible = false;
            try (Cursor data = getContentResolver().query(uri, null, null, null, null, token)) {
                incompatible = data != null && !requestedCategory.equals(data.getExtras().getString("category"));
                if (data != null && !incompatible && !data.getExtras().getBoolean("error")) {
                    int topics = data.getColumnIndex("topics");
                    while (data.moveToNext()) rows.add(new Video(data.getString(0), data.getString(1), data.getInt(2),
                            topics < 0 ? "" : data.getString(topics)));
                    following = data.getExtras().getBoolean("more");
                    error = false;
                }
            } catch (RuntimeException ignored) { }
            boolean ok = !error;
            boolean hasMore = following;
            boolean updateRequired = incompatible;
            runOnUiThread(() -> {
                if (request != token) return;
                request = null;
                if (!GalleryWorkspace.usable(this)) {
                    resumePage = true;
                    return;
                }
                failed = !ok;
                if (ok) {
                    boolean received = !rows.isEmpty();
                    rows.removeIf(row -> !seen.add(row.id));
                    duplicatePages = received && rows.isEmpty() ? duplicatePages + 1 : 0;
                    if (feed.enabled && term.isEmpty() && "relevance".equals(order)) {
                        rows.sort(java.util.Comparator.comparingInt((Video row) -> feed.score(row.title, row.topics)).reversed());
                    }
                    videos.addAll(rows);
                    nextPage = page + 1;
                    more = hasMore && duplicatePages < 4;
                    rebuild(page > 1);
                }
                updateFooter();
                if (updateRequired) status.setText(R.string.official_connector_required);
            });
        });
    }

    private boolean connectorReady() {
        android.content.pm.ProviderInfo info = getPackageManager().resolveContentProvider(AUTHORITY, 0);
        return info != null && CONNECTOR.equals(info.packageName)
                && getPackageManager().checkSignatures(getPackageName(), CONNECTOR) == PackageManager.SIGNATURE_MATCH;
    }

    private boolean desktopPlayerAvailable() {
        try {
            android.content.pm.ActivityInfo player = getPackageManager().getActivityInfo(
                    new ComponentName(CONNECTOR, PLAYER), android.content.pm.PackageManager.GET_META_DATA);
            return player.metaData != null && player.metaData.getBoolean("local.ttlab.official.DESKTOP_PLAYER");
        } catch (android.content.pm.PackageManager.NameNotFoundException unavailable) { return false; }
    }

    private void play(Video video, boolean continueFromLastTime) {
        if (!GalleryWorkspace.usable(this)) return;
        if (!connectorReady()) {
            status.setText(R.string.official_connector_required);
            status.setVisibility(View.VISIBLE);
            return;
        }
        if (desktopNavigation && !desktopPlayerAvailable()) {
            new SecureDialogs.Builder(this).setMessage(R.string.desktop_player_update)
                    .setPositiveButton(android.R.string.ok, null).show();
            return;
        }
        int duration = video.seconds * 1000;
        int resume = continueFromLastTime ? resumeFor(video) : 0;
        Intent intent = new Intent().setComponent(new ComponentName(CONNECTOR, PLAYER))
                .putExtra("video", video.id).putExtra("duration_ms", duration).putExtra("resume_ms", resume);
        if (erome) {
            intent.putExtra("official_site", "erome");
            OfficialLibrary.Progress progress = library.checkpoint(video.id);
            if (resume > 0 && progress != null) {
                intent.putExtra("resume_media", progress.media).putExtra("duration_ms", progress.duration);
            }
        }
        try {
            DesktopSharing.attachPlayer(this, intent);
            startActivityForResult(intent, PLAYBACK);
            if (!continueFromLastTime) {
                library.restart(video.id);
                persist(current -> current.restart(video.id), false);
            }
            if (feed.enabled) {
                feed.learn(video.topics.isEmpty() ? video.title : video.topics, 1);
                saveFeed();
            }
        } catch (android.content.ActivityNotFoundException | SecurityException failure) {
            status.setText(R.string.official_connector_required);
        }
    }

    @Override protected void onActivityResult(int requestCode, int result, Intent data) {
        super.onActivityResult(requestCode, result, data);
        if (requestCode == PLAYBACK && desktopNavigation) DesktopSharing.playerReturned(this);
        if (requestCode != PLAYBACK || result != RESULT_OK || data == null || state == null) return;
        String id = data.getStringExtra("video");
        int position = data.getIntExtra("position_ms", -1);
        int duration = data.getIntExtra("duration_ms", 0);
        String media = data.getStringExtra("media");
        String site = data.getStringExtra("official_site");
        if (!OfficialLibrary.validId(id) || duration <= 0 || duration > OfficialLibrary.MAX_DURATION_MS
                || position < 0 || position > duration || (erome != "erome".equals(site))
                || (erome && !OfficialLibrary.validId(media))) return;
        library.record(id, position, duration, media);
        persist(current -> current.record(id, position, duration, media), false);
        if (tiles != null) rebuild(true);
    }

    private void videoActions(Video video) {
        if (!GalleryWorkspace.usable(this)) return;
        boolean alreadySaved = library.saved.containsKey(video.id);
        int action = alreadySaved ? R.string.lib_remove_watch_later : R.string.view_watch_later;
        boolean canRestart = resumeFor(video) > 0;
        String[] options = canRestart ? new String[]{getString(action), getString(R.string.official_restart)}
                : new String[]{getString(action)};
        new SecureDialogs.Builder(this).setTitle(video.title).setItems(options, (dialog, selected) -> {
            if (selected == 1) {
                play(video, false);
                return;
            }
            if (alreadySaved) {
                savedRevision++;
                library.saved.remove(video.id);
                persist(current -> current.saved.remove(video.id), true);
            } else if (library.save(video)) {
                savedRevision++;
                persist(current -> {
                    if (!current.save(video)) throw new IllegalStateException("Saved video limit");
                }, true);
            } else {
                Toast.makeText(this, R.string.official_saved_limit, Toast.LENGTH_SHORT).show();
                return;
            }
            if (showingSaved) {
                rebuild(true);
                updateFooter();
            }
            Toast.makeText(this, alreadySaved ? R.string.official_saved_removed : R.string.official_saved_confirmation,
                    Toast.LENGTH_SHORT).show();
        }).show();
    }

    private void showSaved(boolean show) {
        if (!GalleryWorkspace.usable(this) || !categoryReady || show == showingSaved) return;
        if (show) {
            rememberPlace();
            if (cancel()) resumePage = true;
            restoring = null;
        }
        showingSaved = show;
        savedTab.setText(show ? R.string.browse_library : R.string.lib_saved);
        searchRow.setVisibility(show ? View.GONE : View.VISIBLE);
        filterRow.setVisibility(show ? View.GONE : View.VISIBLE);
        if (!show) restoring = library.place;
        rebuild(false);
        if (show) refreshSaved();
        updateFooter();
        updateWorkspaceBack();
        if (!show) startCatalogue();
    }

    private void rememberPlace() {
        if (!categoryReady || showingSaved || restoring != null || grid == null || state == null || !State.unlocked) return;
        int first = grid.getFirstVisiblePosition();
        View child = grid.getChildAt(0);
        String anchor = child != null && first < tiles.getCount() ? tiles.getItem(first).id : "";
        int offset = child == null ? 0 : child.getTop() - grid.getPaddingTop();
        rememberPlace(new Place(term, order, durationFilter, category, anchor, first, offset, nextPage - 1));
    }

    private void rememberPlace(Place place) {
        if (place.same(library.place)) return;
        library.place = place;
        persist(current -> current.place = place, false);
    }

    private int resumeFor(Video video) {
        if (!erome) return library.resume(video.id, video.seconds * 1000);
        OfficialLibrary.Progress progress = library.checkpoint(video.id);
        return progress != null && !progress.media.isEmpty() ? progress.position : 0;
    }

    private void persist(Consumer<OfficialLibrary> update, boolean sharedSavedVideos) {
        State origin = state;
        boolean desktop = desktopNavigation && !sharedSavedVideos;
        storage.execute(() -> {
            try {
                if (State.maintenance) return;
                // Every window uses this executor. Re-read the authoritative record before merging a change.
                OfficialLibrary current = OfficialLibrary.read(origin.securityVault, erome, desktop);
                update.accept(current);
                current.write(origin.securityVault, erome, desktop);
            } catch (Exception failure) {
                if (sharedSavedVideos) runOnUiThread(() -> {
                    if (GalleryWorkspace.usable(this)) {
                        Toast.makeText(this, R.string.official_library_save_error, Toast.LENGTH_SHORT).show();
                        refreshSaved();
                    }
                });
            }
        });
    }

    private void refreshSaved() {
        if (!categoryReady || !GalleryWorkspace.usable(this)) return;
        State origin = state;
        int expectedRevision = savedRevision;
        storage.execute(() -> {
            try {
                OfficialLibrary shared = OfficialLibrary.read(origin.securityVault, erome);
                runOnUiThread(() -> {
                    if (state != origin || expectedRevision != savedRevision || !GalleryWorkspace.usable(this)) return;
                    library.replaceSavedFrom(shared);
                    if (showingSaved) {
                        rebuild(true);
                        updateFooter();
                    }
                });
            } catch (Exception ignored) { }
        });
    }

    private void rebuild(boolean keepPosition) {
        int first = grid.getFirstVisiblePosition();
        View child = grid.getChildAt(0);
        int top = child == null ? 0 : child.getTop();
        tiles.rows.clear();
        if (showingSaved) {
            tiles.rows.addAll(library.saved.values());
            java.util.Collections.reverse(tiles.rows);
        } else for (Video video : videos) {
            if (durationFilter == 0 || (durationFilter == 1 && video.seconds > 0 && video.seconds <= 600)
                    || (durationFilter == 2 && video.seconds > 600)) {
                tiles.rows.add(video);
            }
        }
        tiles.notifyDataSetChanged();
        if (restoring != null) restorePlace();
        else if (keepPosition && child != null && tiles.getCount() > 0) GalleryUi.restoreGrid(grid, first, top);
        else grid.setSelection(0);
        scheduleImages(0);
    }

    private void restorePlace() {
        Place place = restoring;
        if (!place.anchor.isEmpty() && more && nextPage <= place.page) {
            grid.post(this::load);
            return;
        }
        int index = -1;
        if (!place.anchor.isEmpty()) {
            for (int i = 0; i < tiles.getCount(); i++) {
                if (place.anchor.equals(tiles.getItem(i).id)) {
                    index = i;
                    break;
                }
            }
        }
        if (tiles.getCount() == 0) {
            restoring = null;
            return;
        }
        int position = index >= 0 ? index : Math.min(place.index, tiles.getCount() - 1);
        int top = place.offset + grid.getPaddingTop();
        GalleryUi.restoreGrid(grid, position, top);
        grid.getViewTreeObserver().addOnPreDrawListener(new android.view.ViewTreeObserver.OnPreDrawListener() {
            @Override public boolean onPreDraw() {
                grid.getViewTreeObserver().removeOnPreDrawListener(this);
                grid.post(() -> settleViewport(place, position, top));
                return true;
            }
        });
    }

    private void settleViewport(Place place, int position, int top) {
        if (restoring != place || showingSaved || isDestroyed()) return;
        View first = grid.getChildAt(0);
        if (first == null) {
            restoring = null;
            return;
        }
        int columns = Math.max(1, grid.getNumColumns());
        int initial = grid.getFirstVisiblePosition();
        int initialTop = first.getTop();
        int rowHeight = first.getHeight() + grid.getVerticalSpacing();
        int pixels = (position / columns - initial / columns) * rowHeight + initialTop - top;
        if (pixels != 0) grid.scrollListBy(pixels);
        View after = grid.getChildAt(0);
        if (pixels == 0 || after == null || (initial == grid.getFirstVisiblePosition() && initialTop == after.getTop())) {
            restoring = null;
        } else {
            grid.postOnAnimation(() -> settleViewport(place, position, top));
        }
    }

    private void updateFooter() {
        int message = showingSaved ? (tiles.getCount() == 0
                    ? (erome ? R.string.official_erome_saved_empty : R.string.official_saved_empty) : 0)
                : request != null ? R.string.lib_loading
                : failed ? R.string.lib_search_error : tiles.getCount() == 0
                    ? (erome ? R.string.official_erome_empty : R.string.official_empty) : 0;
        status.setVisibility(message == 0 ? View.GONE : View.VISIBLE);
        if (message != 0) status.setText(message);
        loadMore.setVisibility(!showingSaved && more && request == null ? View.VISIBLE : View.GONE);
        loadMore.setText(failed ? R.string.lib_retry : erome ? R.string.official_erome_more : R.string.official_more);
    }

    @Override protected void onResume() {
        super.onResume();
        startCatalogue();
        refreshSaved();
    }

    @Override protected void onPause() {
        rememberPlace();
        super.onPause();
    }

    @Override boolean hasWorkspaceBack() { return showingSaved; }

    @Override boolean handleWorkspaceBack() {
        showSaved(false);
        return true;
    }

    @Override void onUnlocked() {
        startCatalogue();
    }

    @Override void onCovered() {
        if (cancel() && status != null) {
            resumePage = true;
            updateFooter();
        }
        if (grid != null) grid.removeCallbacks(imagePump);
        imageAttempts.clear();
        retryImagesAt.clear();
    }

    private boolean cancel() {
        if (request == null) return false;
        request.cancel();
        request = null;
        return true;
    }

    @Override protected void onDestroy() {
        cancel();
        if (grid != null) grid.removeCallbacks(imagePump);
        catalogue.shutdownNow();
        images.shutdownNow();
        thumbnails.evictAll();
        super.onDestroy();
    }

    private final class Tiles extends BaseAdapter {
        final List<Video> rows = new ArrayList<>();
        @Override public int getCount() { return rows.size(); }
        @Override public Video getItem(int position) { return rows.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override public View getView(int position, View recycled, ViewGroup parent) {
            LinearLayout tile = (LinearLayout) recycled;
            if (tile == null) {
                tile = GalleryWorkspace.page(OfficialCatalogueActivity.this);
                tile.setBackgroundColor(getColor(R.color.gallery_surface_container));
                ImageView preview = new ImageView(OfficialCatalogueActivity.this);
                tile.addView(preview, new LinearLayout.LayoutParams(-1, dp(96)));
                TextView title = text("", 13, getColor(R.color.gallery_foreground));
                title.setPadding(dp(7), dp(4), dp(7), 0);
                title.setMaxLines(2);
                title.setEllipsize(TextUtils.TruncateAt.END);
                tile.addView(title, new LinearLayout.LayoutParams(-1, dp(42)));
            }
            Video video = getItem(position);
            TextView title = (TextView) tile.getChildAt(1);
            int resume = resumeFor(video) / 1000;
            title.setText(resume > 0 ? getString(R.string.official_resume_at, video.title, resume / 60, resume % 60)
                    : video.title);
            ImageView image = (ImageView) tile.getChildAt(0);
            image.setTag(video.id);
            Bitmap thumbnail = thumbnails.get(video.id);
            if (thumbnail != null) {
                image.setScaleType(ImageView.ScaleType.CENTER_CROP);
                image.setImageBitmap(thumbnail);
            }
            else {
                image.setScaleType(ImageView.ScaleType.CENTER);
                image.setImageResource(R.drawable.ic_viewer_play);
                scheduleImages(0);
            }
            return tile;
        }
    }

    private void scheduleImages(long delay) {
        if (grid == null || images.isShutdown() || !GalleryWorkspace.usable(this)) return;
        grid.removeCallbacks(imagePump);
        grid.postDelayed(imagePump, delay);
    }

    private void loadVisibleImages() {
        if (!GalleryWorkspace.usable(this) || images.isShutdown()) return;
        Set<String> visible = new HashSet<>();
        long now = SystemClock.elapsedRealtime();
        long next = Long.MAX_VALUE;
        for (int i = 0; i < grid.getChildCount(); i++) {
            ImageView preview = (ImageView) ((ViewGroup) grid.getChildAt(i)).getChildAt(0);
            String id = (String) preview.getTag();
            if (id == null) continue;
            visible.add(id);
            Bitmap cached = thumbnails.get(id);
            if (cached != null) {
                paintThumbnail(preview, cached);
                continue;
            }
            if (loadingImages.contains(id) || imageAttempts.getOrDefault(id, 0) >= 3) continue;
            long due = retryImagesAt.getOrDefault(id, 0L);
            if (due > now) {
                next = Math.min(next, due);
            } else if (loadingImages.size() < 3) {
                loadingImages.add(id);
                images.execute(() -> {
                    Bitmap bitmap = preview(id);
                    runOnUiThread(() -> {
                        loadingImages.remove(id);
                        if (isDestroyed()) return;
                        if (bitmap != null) {
                            thumbnails.put(id, bitmap);
                        } else {
                            int attempt = imageAttempts.getOrDefault(id, 0) + 1;
                            imageAttempts.put(id, attempt);
                            retryImagesAt.put(id, SystemClock.elapsedRealtime() + 1000L * attempt);
                        }
                        scheduleImages(0);
                    });
                });
            }
        }
        imageAttempts.keySet().retainAll(visible);
        retryImagesAt.keySet().retainAll(visible);
        if (next != Long.MAX_VALUE && loadingImages.size() < 3) scheduleImages(next - now);
    }

    private static void paintThumbnail(ImageView image, Bitmap bitmap) {
        image.setScaleType(ImageView.ScaleType.CENTER_CROP);
        image.setImageBitmap(bitmap);
    }

    private Bitmap preview(String id) {
        Uri uri = sourceBase.buildUpon().appendPath("thumbnail").appendQueryParameter("id", id).build();
        try (InputStream in = getContentResolver().openInputStream(uri);
             ByteArrayOutputStream data = new ByteArrayOutputStream()) {
            if (in == null) return null;
            byte[] bytes = new byte[8192];
            for (int count; (count = in.read(bytes)) != -1;) {
                if (data.size() + count > 600_000) return null;
                data.write(bytes, 0, count);
            }
            byte[] payload = data.toByteArray();
            BitmapFactory.Options options = new BitmapFactory.Options();
            options.inJustDecodeBounds = true;
            BitmapFactory.decodeByteArray(payload, 0, payload.length, options);
            if (options.outWidth <= 0 || options.outHeight <= 0) return null;
            options.inSampleSize = 1;
            while (Math.max(options.outWidth, options.outHeight) / options.inSampleSize > 512) options.inSampleSize *= 2;
            options.inJustDecodeBounds = false;
            return BitmapFactory.decodeByteArray(payload, 0, payload.length, options);
        } catch (Exception ignored) {
            return null;
        }
    }
}
