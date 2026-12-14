package local.ttlab.gallery;

import android.content.Intent;
import android.content.res.Configuration;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputFilter;
import android.text.TextUtils;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.widget.AbsListView;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.CheckedTextView;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.GridView;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

/** A read-only library for the source authorized on the phone. */
public final class DesktopLibraryActivity extends SecureActivity {
    private LinearLayout body;
    private FrameLayout media;
    private ListView chatList;
    private EditText search;
    private GalleryGridView grid;
    private TextView status;
    private PagedAdapter adapter;
    private int channel, request;
    private boolean resumed;
    private final Runnable reload = this::refresh;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (!DesktopSharing.allowed(this)) {
            finish();
            return;
        }

        LinearLayout page = GalleryWorkspace.page(this);
        page.setFocusableInTouchMode(true);
        String title = getString(R.string.desktop_title) + " · " + UiSource.label(this, state.key);
        LinearLayout toolbar = GalleryWorkspace.toolbar(this, title, null, null);
        Button stop = GalleryUi.button(this, getString(R.string.desktop_stop), false);
        stop.setOnClickListener(view -> {
            if (DesktopSharing.allowed(this)) DesktopSharing.end();
        });
        toolbar.addView(stop, new LinearLayout.LayoutParams(-2, dp(48)));
        page.addView(toolbar);

        search = new EditText(this);
        search.setHint(R.string.lib_search_name);
        search.setTextSize(16);
        search.setSingleLine(true);
        search.setSaveEnabled(false);
        search.setFilters(new InputFilter[]{new InputFilter.LengthFilter(4096)});
        search.setImeOptions(EditorInfo.IME_ACTION_SEARCH | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        search.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        LinearLayout.LayoutParams searchSize = new LinearLayout.LayoutParams(-1, dp(56));
        searchSize.setMargins(dp(16), 0, dp(16), dp(8));
        page.addView(search, searchSize);

        body = new LinearLayout(this);
        if (!UiSource.isLocal(this)) {
            chatList = new ListView(this);
            chatList.setChoiceMode(ListView.CHOICE_MODE_SINGLE);
            chatList.setSaveEnabled(false);
            chatList.setBackgroundColor(getColor(R.color.gallery_surface_container));
            body.addView(chatList);
        }

        media = new FrameLayout(this);
        grid = new GalleryGridView(this);
        grid.setTag("desktop-media-grid");
        grid.setSaveEnabled(false);
        grid.setVerticalScrollBarEnabled(true);
        grid.setNumColumns(GridView.AUTO_FIT);
        grid.setColumnWidth(dp(172));
        grid.setStretchMode(GridView.STRETCH_COLUMN_WIDTH);
        grid.setHorizontalSpacing(dp(8));
        grid.setVerticalSpacing(dp(8));
        grid.setPadding(dp(12), dp(8), dp(12), dp(12));
        grid.setClipToPadding(false);
        grid.addOnLayoutChangeListener((view, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
            int width = right - left - grid.getPaddingLeft() - grid.getPaddingRight();
            int tileWidth = Math.max(dp(172), (width + 11) / 12);
            if (grid.getRequestedColumnWidth() != tileWidth) grid.setColumnWidth(tileWidth);
        });
        media.addView(grid, new FrameLayout.LayoutParams(-1, -1));
        status = text(getString(R.string.lib_loading), 16, getColor(R.color.gallery_muted));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setPadding(dp(16), dp(8), dp(16), dp(8));
        status.setGravity(Gravity.CENTER);
        media.addView(status, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER));
        body.addView(media);
        page.addView(body, new LinearLayout.LayoutParams(-1, 0, 1));
        resize(getResources().getConfiguration());
        content(page);
        page.requestFocus();

        grid.setOnItemClickListener((parent, view, position, id) -> open(position));
        grid.setOnScrollListener(new AbsListView.OnScrollListener() {
            @Override public void onScrollStateChanged(AbsListView view, int state) {
                if (adapter != null && state == SCROLL_STATE_IDLE) {
                    adapter.viewport(grid.getFirstVisiblePosition(), grid.getChildCount(), true);
                }
            }

            @Override public void onScroll(AbsListView view, int first, int visible, int total) {
                if (adapter != null) adapter.viewport(first, visible, false);
            }
        });
        search.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) { }
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {
                request++;
                search.removeCallbacks(reload);
                search.postDelayed(reload, 150);
            }
            @Override public void afterTextChanged(Editable text) { }
        });
    }

    @Override protected void onResume() {
        super.onResume();
        if (!DesktopSharing.allowed(this)) {
            finish();
            return;
        }
        resumed = true;
        if (chatList != null && chatList.getAdapter() == null) loadChats();
        if (adapter != null) adapter.resume();
        if (adapter == null || !adapter.snapshot().key().equals(currentFilter().key())) refresh();
    }

    @Override protected void onPause() {
        resumed = false;
        request++;
        if (search != null) search.removeCallbacks(reload);
        super.onPause();
    }

    @Override void onCovered() {
        if (adapter != null) adapter.suspend();
    }

    @Override protected void onDestroy() {
        if (adapter != null) adapter.close();
        super.onDestroy();
    }

    @Override public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        if (body != null) resize(configuration);
    }

    @Override public boolean onKeyShortcut(int code, KeyEvent event) {
        if (code == KeyEvent.KEYCODE_F && event.isCtrlPressed() && resumed && DesktopSharing.allowed(this)) {
            search.requestFocus();
            search.selectAll();
            return true;
        }
        return super.onKeyShortcut(code, event);
    }

    private void resize(Configuration configuration) {
        boolean wide = configuration.screenWidthDp >= 840;
        body.setOrientation(wide ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        if (chatList != null) {
            chatList.setLayoutParams(wide ? new LinearLayout.LayoutParams(dp(250), -1)
                    : new LinearLayout.LayoutParams(-1, dp(144)));
        }
        media.setLayoutParams(wide ? new LinearLayout.LayoutParams(0, -1, 1)
                : new LinearLayout.LayoutParams(-1, 0, 1));
    }

    private void loadChats() {
        State source = state;
        String all = getString(UiSource.isTato(this) ? R.string.lib_all_channels : R.string.lib_all_chats);
        source.database.execute(() -> {
            List<Source.Channel> chats = new ArrayList<>();
            chats.add(new Source.Channel(0, all));
            try {
                chats.addAll(source.library.channels());
            } catch (RuntimeException unavailable) {
                // The aggregate library still works while the chat index is unavailable.
            }
            runOnUiThread(() -> {
                if (!resumed || !DesktopSharing.allowed(this)) return;
                chatList.setAdapter(new BaseAdapter() {
                    @Override public int getCount() { return chats.size(); }
                    @Override public Source.Channel getItem(int position) { return chats.get(position); }
                    @Override public long getItemId(int position) { return getItem(position).id; }
                    @Override public View getView(int position, View convert, ViewGroup parent) {
                        CheckedTextView row = convert instanceof CheckedTextView
                                ? (CheckedTextView)convert : new CheckedTextView(DesktopLibraryActivity.this);
                        Source.Channel item = getItem(position);
                        row.setPadding(dp(16), dp(8), dp(16), dp(8));
                        row.setMinHeight(dp(48));
                        row.setGravity(Gravity.CENTER_VERTICAL);
                        row.setSingleLine(true);
                        row.setEllipsize(TextUtils.TruncateAt.END);
                        row.setText(item.title);
                        row.setTextSize(15);
                        row.setChecked(item.id == channel);
                        row.setTextColor(getColor(item.id == channel ? R.color.gallery_primary : R.color.gallery_foreground));
                        return row;
                    }
                });
                chatList.setItemChecked(0, true);
                chatList.setOnItemClickListener((parent, view, position, id) -> {
                    if (!DesktopSharing.allowed(this) || channel == chats.get(position).id) return;
                    channel = chats.get(position).id;
                    ((BaseAdapter)chatList.getAdapter()).notifyDataSetChanged();
                    refresh();
                });
            });
        });
    }

    private MediaFilter currentFilter() {
        MediaFilter filter = new MediaFilter();
        filter.channel = channel;
        filter.query = search.getText().toString().trim();
        return filter;
    }

    private void refresh() {
        if (!resumed || !DesktopSharing.allowed(this)) return;
        search.removeCallbacks(reload);
        int generation = ++request;
        State source = state;
        MediaFilter filter = currentFilter();
        source.database.execute(() -> {
            int result;
            try {
                result = source.library.count(filter);
            } catch (RuntimeException unavailable) {
                result = -1;
            }
            int count = result;
            runOnUiThread(() -> {
                if (generation != request || !resumed || !DesktopSharing.allowed(this)) return;
                if (adapter != null) adapter.close();
                adapter = count > 0 ? new PagedAdapter(this, source, filter, count) : null;
                grid.setAdapter(adapter);
                status.setText(count < 0 ? R.string.lib_filter_apply_error
                        : filter.query.isEmpty() ? R.string.desktop_no_media : R.string.lib_empty_filtered);
                status.setVisibility(count > 0 ? View.GONE : View.VISIBLE);
            });
        });
    }

    private void open(int position) {
        if (!resumed || !DesktopSharing.allowed(this) || adapter == null) return;
        MediaFilter filter = adapter.snapshot();
        if (!filter.key().equals(currentFilter().key())) return;
        Item item = adapter.item(position);
        if (item == null) return;
        Intent viewer = sourceIntent(ViewerActivity.class)
                .putExtra(DesktopSharing.EXTRA_SESSION, getIntent().getStringExtra(DesktopSharing.EXTRA_SESSION))
                .putExtra("channel", item.channel)
                .putExtra("id", item.id)
                .putExtra("revision", item.revision)
                .putExtra("viewer-filter", filter.bundle());
        startActivity(viewer);
    }
}
