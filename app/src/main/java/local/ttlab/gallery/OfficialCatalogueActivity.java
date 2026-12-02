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

public final class OfficialCatalogueActivity extends SecureActivity {
    private static final String[] CATEGORIES = {"all", "straight", "gay", "transgender"};
    private static final String CATEGORY_SETTING = "official-category";
    private static final String FEED_SETTING = "official-feed";
    private static final String CONNECTOR = BuildConfig.ISOLATED_CLIENT
            ? BuildConfig.ISOLATED_HOST : BuildConfig.TELEGRAM_PACKAGE;
    private static final String AUTHORITY = CONNECTOR + ".official.catalogue";
    private static final Uri BASE = Uri.parse("content://" + AUTHORITY);
    private static final String PLAYER = "local.ttlab.official.OfficialPlayerActivity";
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
    private CancellationSignal request;
    private OfficialFeed feed = new OfficialFeed();

    static void sourceLink(SecureActivity activity, LinearLayout rows, Runnable before) {
        GalleryWorkspace.link(activity, rows, "Pornhub", activity.getString(R.string.official_source_detail), () -> {
            before.run();
            activity.startActivity(activity.sourceIntent(OfficialCatalogueActivity.class));
        });
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (state == null) return;
        LinearLayout page = GalleryWorkspace.page(this);
        LinearLayout header = GalleryWorkspace.toolbar(this, "Pornhub", null, null);
        Button close = GalleryUi.button(this, getString(R.string.lib_close), false);
        close.setOnClickListener(view -> finish());
        header.addView(close);
        page.addView(header);

        LinearLayout search = new LinearLayout(this);
        search.setPadding(dp(12), 0, dp(12), 0);
        entry = new EditText(this);
        entry.setSingleLine(true);
        entry.setSaveEnabled(false);
        entry.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        entry.setFilters(new InputFilter[]{new InputFilter.LengthFilter(120)});
        entry.setImeOptions(EditorInfo.IME_ACTION_SEARCH | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        entry.setHint(R.string.official_search_hint);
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

        LinearLayout filterRow = new LinearLayout(this);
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
        grid.setOnItemClickListener((parent, view, position, id) -> play(tiles.getItem(position)));
        grid.setOnScrollListener(new AbsListView.OnScrollListener() {
            @Override public void onScrollStateChanged(AbsListView view, int state) { }
            @Override public void onScroll(AbsListView view, int first, int visible, int total) {
                scheduleImages(0);
                if (!failed && total > 0 && visible > 0 && first > 0 && first + visible >= total - 6) {
                    grid.post(OfficialCatalogueActivity.this::load);
                }
            }
        });
        page.addView(grid, new LinearLayout.LayoutParams(-1, 0, 1));
        status = text("", 14, getColor(R.color.gallery_muted));
        status.setPadding(dp(16), dp(4), dp(16), dp(4));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        page.addView(status);
        loadMore = GalleryUi.button(this, getString(R.string.official_more), false);
        loadMore.setOnClickListener(view -> load());
        page.addView(loadMore);
        page.setFocusableInTouchMode(true);
        content(page);
        page.requestFocus();
        updateFooter();
    }

    private void submit() {
        if (!GalleryWorkspace.usable(this)) return;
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
        rebuild(false);
        load();
    }

    private void showFilters() {
        if (!GalleryWorkspace.usable(this)) return;
        String[] labels = getResources().getStringArray(R.array.official_filter_options);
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
                rebuild(false);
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
                origin.securityVault.secret(FEED_SETTING, snapshot);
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

    private String categoryTitle() {
        return getString(R.string.official_category, getResources().getStringArray(R.array.official_categories)[category]);
    }

    private void chooseCategory() {
        if (!GalleryWorkspace.usable(this) || !categoryReady) return;
        new SecureDialogs.Builder(this).setTitle(R.string.official_categories_title)
                .setSingleChoiceItems(R.array.official_categories, category, (dialog, selection) -> {
                    dialog.dismiss();
                    if (category == selection) return;
                    category = selection;
                    categoryButton.setText(categoryTitle());
                    State origin = state;
                    origin.database.execute(() -> {
                        try {
                            origin.securityVault.secret(CATEGORY_SETTING, new byte[]{(byte) selection});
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
        origin.database.execute(() -> {
            int saved = 0;
            try {
                byte[] value = origin.securityVault.secret(CATEGORY_SETTING);
                if (value != null && value.length == 1 && value[0] >= 0 && value[0] < CATEGORIES.length) {
                    saved = value[0];
                }
            } catch (Exception ignored) { }
            int restored = saved;
            OfficialFeed restoredFeed = new OfficialFeed();
            try { restoredFeed = OfficialFeed.decode(origin.securityVault.secret(FEED_SETTING)); }
            catch (Exception ignored) { }
            OfficialFeed savedFeed = restoredFeed;
            runOnUiThread(() -> {
                if (isFinishing() || isDestroyed()) return;
                category = restored;
                feed = savedFeed;
                readingCategory = false;
                categoryReady = true;
                categoryButton.setText(categoryTitle());
                categoryButton.setEnabled(true);
                load();
            });
        });
    }

    private void load() {
        if (!GalleryWorkspace.usable(this) || !categoryReady || request != null || !more) return;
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
        String requestedCategory = CATEGORIES[category];
        Uri uri = BASE.buildUpon().appendPath("search").appendQueryParameter("q", term)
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
                    if (feed.enabled && term.isEmpty()) {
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

    private void play(Video video) {
        if (!GalleryWorkspace.usable(this)) return;
        Intent intent = new Intent().setComponent(new ComponentName(CONNECTOR, PLAYER)).putExtra("video", video.id);
        try {
            startActivityForResult(intent, 1);
            if (feed.enabled) {
                feed.learn(video.topics.isEmpty() ? video.title : video.topics, 1);
                saveFeed();
            }
        } catch (android.content.ActivityNotFoundException | SecurityException failure) {
            status.setText(R.string.official_connector_required);
        }
    }

    private void rebuild(boolean keepPosition) {
        int first = grid.getFirstVisiblePosition();
        View child = grid.getChildAt(0);
        int top = child == null ? 0 : child.getTop();
        tiles.rows.clear();
        for (Video video : videos) {
            if (durationFilter == 0 || (durationFilter == 1 && video.seconds > 0 && video.seconds <= 600)
                    || (durationFilter == 2 && video.seconds > 600)) {
                tiles.rows.add(video);
            }
        }
        tiles.notifyDataSetChanged();
        if (keepPosition && child != null && tiles.getCount() > 0) grid.setSelectionFromTop(first, top);
        else grid.setSelection(0);
        scheduleImages(0);
    }

    private void updateFooter() {
        int message = request != null ? R.string.lib_loading
                : failed ? R.string.lib_search_error : tiles.getCount() == 0 ? R.string.official_empty : 0;
        status.setVisibility(message == 0 ? View.GONE : View.VISIBLE);
        if (message != 0) status.setText(message);
        loadMore.setVisibility(more && request == null ? View.VISIBLE : View.GONE);
        loadMore.setText(failed ? R.string.lib_retry : R.string.official_more);
    }

    @Override protected void onResume() {
        super.onResume();
        startCatalogue();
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

    private static final class Video {
        final String id;
        final String title;
        final int seconds;
        final String topics;
        Video(String id, String title, int seconds, String topics) {
            this.id = id;
            this.title = title;
            this.seconds = seconds;
            this.topics = topics == null ? "" : topics;
        }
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
            ((TextView) tile.getChildAt(1)).setText(video.title);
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
        Uri uri = BASE.buildUpon().appendPath("thumbnail").appendQueryParameter("id", id).build();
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
