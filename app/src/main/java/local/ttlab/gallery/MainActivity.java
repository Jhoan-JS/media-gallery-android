package local.ttlab.gallery;

import android.app.AlertDialog;
import android.app.DatePickerDialog;
import android.app.Dialog;
import android.content.*;
import android.content.res.Configuration;
import android.graphics.Typeface;
import android.os.*;
import android.text.*;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import java.text.DateFormat;
import java.util.*;

public class MainActivity extends SecureActivity {
    static final int FG=0xffE8ECE5,MUTED=0xffADB5AA,ACCENT=0xffBDC9A4;
    private EditText search;private TextView title,status,empty;
    private LinearLayout emptyPanel;
    private Button emptyAction;
    private Button channelControl,searchBoth;private ImageButton overflow,filters;
    private GalleryGridView grid;private ListView channelView;private FrameLayout body;
    private GalleryWorkspace workspace;
    private MediaFilter returnFromSaved;
    private String pendingSection;
    private SponsoredBanner sponsored;
    private ActionMode selectionMode;private final LinkedHashMap<String,Item> selected=new LinkedHashMap<>();private boolean selectionBusy;
    private SelectionViewport selectionViewport;
    private static final class SelectionViewport {
        final String key;final Item item;final int position,top;
        SelectionViewport(String key,Item item,int position,int top){this.key=key;this.item=item;this.position=position;this.top=top;}
    }
    private Map<Integer,Library.ChatStatus> chatStatus=new HashMap<>();
    private ChatFolders.Snapshot chatFolders=new ChatFolders.Snapshot();
    private long chatFolderId;
    private boolean desktopNavigation;
    private boolean gridIdle=true;private PagedAdapter adapter;private SharedPreferences preferences;
    private int channelId,type,columns=3,revision,collectionTitleRevision,personalContext;
    private final UndoBar undo=new UndoBar(this);
    private long from,until;private boolean offline,duplicates,downloads,channelsMode,loaded,listening,expanded,stackResends;
    private MediaFilter advanced=new MediaFilter();private boolean refreshInFlight,refreshAgain,restoreViewport;private String viewportKey="";private int viewportPosition,viewportTop;private Item viewportAnchor;
    private String filterKey="",mediaQuery="";private List<Source.Channel> channelList=new ArrayList<>();
    private final Handler handler=new Handler(Looper.getMainLooper());
    private final Runnable updateSearch=this::refresh;
    private final Runnable updateCatalogue=()->{loadChannels();refresh();};
    private final BroadcastReceiver changes=new BroadcastReceiver(){@Override public void onReceive(Context c,Intent intent){if(state!=null&&state.key.equals(intent.getStringExtra("source"))){updateSyncControl();if(DownloadService.CHANGED.equals(intent.getAction())&&!intent.getBooleanExtra("catalogue",true))return;handler.removeCallbacks(updateCatalogue);handler.postDelayed(updateCatalogue,250);}}};

    @Override public boolean onKeyShortcut(int code, android.view.KeyEvent event) {
        if (desktopNavigation && code == android.view.KeyEvent.KEYCODE_F && event.isCtrlPressed()
                && search != null && DesktopSharing.allowed(this)) {
            search.requestFocus();
            search.selectAll();
            return true;
        }
        return super.onKeyShortcut(code, event);
    }

    @Override public void onCreate(Bundle saved){
        setTheme(R.style.GalleryLibraryTheme);super.onCreate(saved);if(state==null)return;
        desktopNavigation = DesktopSharing.isDesktop(this);
        UiSource.remember(this, state.key);
        if (SourceId.web(state.key)) {
            UiSource.open(this, state.key, GalleryWorkspace.destination(getIntent()));
            finish();
            return;
        }
        if (saved != null) pendingSection = saved.getString(GalleryWorkspace.SECTION);
        else if (getIntent().hasExtra(GalleryWorkspace.SECTION)) pendingSection = GalleryWorkspace.destination(getIntent());
        authorizationSource=saved==null?null:saved.getString("authorization-source");
        loadPreferences();
        downloads=saved!=null?saved.getBoolean("downloads"):getIntent().getBooleanExtra("downloads",false);
        channelsMode=saved!=null?saved.getBoolean("channels"):"channels".equals(getIntent().getStringExtra("section"));
        if(UiSource.isLocal(this))channelsMode=downloads=false;
        mediaQuery=preferences.getString(navigationKey("query"),"");
        expanded=GalleryWorkspace.usesRail(getResources().getConfiguration());
        LinearLayout page = GalleryWorkspace.page(this);
        LinearLayout top = GalleryWorkspace.toolbar(this, getString(R.string.lib_library), this::sourceChanged, this::showSettings);
        title = top.findViewWithTag(GalleryWorkspace.TITLE);
        page.addView(top);
        LinearLayout searchRow=row();searchRow.setPadding(dp(16),0,dp(16),dp(10));
        LinearLayout searchBox=row();searchBox.setBackground(GalleryUi.background(color(R.color.gallery_surface_container),dp(12)));
        ImageView searchIcon=new ImageView(this);searchIcon.setImageResource(R.drawable.ic_gallery_search);searchIcon.setImageTintList(android.content.res.ColorStateList.valueOf(MUTED));searchIcon.setPadding(dp(14),dp(14),dp(8),dp(14));searchIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);searchBox.addView(searchIcon,new LinearLayout.LayoutParams(dp(44),dp(52)));
        search=new EditText(this);search.setSingleLine(true);search.setTextSize(16);search.setTextColor(FG);search.setHintTextColor(MUTED);search.setBackgroundColor(android.graphics.Color.TRANSPARENT);search.setPadding(0,0,0,0);search.setHint(getString(R.string.lib_search_name));search.setContentDescription(getString(R.string.lib_search_name));search.setInputType(android.text.InputType.TYPE_CLASS_TEXT);search.setImeOptions(EditorInfo.IME_ACTION_SEARCH|EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);search.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);search.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(4096)});search.setSaveEnabled(false);search.setText(channelsMode?"":mediaQuery);searchBox.addView(search,new LinearLayout.LayoutParams(0,dp(52),1));
        searchBoth=GalleryUi.button(this,getString(R.string.lib_search_both),false);searchBoth.setTag("search-both");
        searchBoth.setContentDescription(getString(R.string.lib_search_both_sources));searchBoth.setPadding(dp(10),0,dp(10),0);
        searchBoth.setOnClickListener(v->{if(state.unlocked&&biometricCurrent(unlockEpoch()))startActivity(sourceIntent(CombinedSearchActivity.class));});
        searchBox.addView(searchBoth,new LinearLayout.LayoutParams(-2,dp(48)));
        ImageButton clear=GalleryUi.icon(this,R.drawable.ic_gallery_close,getString(R.string.lib_clear_search));clear.setOnClickListener(v->search.setText(""));searchBox.addView(clear);searchRow.addView(searchBox,new LinearLayout.LayoutParams(0,dp(52),1));
        filters = GalleryUi.icon(this, R.drawable.ic_gallery_filter, getString(R.string.lib_filters));
        filters.setOnClickListener(view -> showFilters());
        searchRow.addView(filters);
        page.addView(searchRow);
        LinearLayout tools=row();tools.setPadding(dp(16),0,dp(20),dp(4));
        channelControl=button((UiSource.isTato(this)?getString(R.string.lib_all_channels):getString(R.string.lib_all_chats)));channelControl.setBackgroundColor(android.graphics.Color.TRANSPARENT);channelControl.setPadding(dp(4),0,dp(8),0);channelControl.setTextSize(14);channelControl.setSingleLine(true);channelControl.setEllipsize(TextUtils.TruncateAt.END);channelControl.setCompoundDrawablesRelativeWithIntrinsicBounds(null,null,icon(R.drawable.ic_gallery_chevron_down),null);channelControl.setCompoundDrawablePadding(dp(4));tools.addView(channelControl,new LinearLayout.LayoutParams(0,dp(48),1));channelControl.setOnClickListener(v -> {
            if (UiSource.isLocal(this)) navigate("import");
            else if (channelsMode) showChatFolders();
            else showChannels();
        });
        status=text("",12,MUTED);status.setSingleLine(true);status.setMaxWidth(dp(150));status.setEllipsize(TextUtils.TruncateAt.END);status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);tools.addView(status,new LinearLayout.LayoutParams(-2,-2));
        overflow = GalleryUi.icon(this, R.drawable.ic_gallery_more, getString(R.string.lib_library_options));
        overflow.setOnClickListener(view -> showOverflow());
        tools.addView(overflow);
        page.addView(tools);
        sponsored=null;
        body=new FrameLayout(this);grid=new GalleryGridView(this);grid.setNumColumns(columns);grid.setStretchMode(GridView.STRETCH_COLUMN_WIDTH);grid.setHorizontalSpacing(dp(5));grid.setVerticalSpacing(dp(5));grid.setClipToPadding(false);grid.setPadding(dp(12),0,dp(12),dp(16));grid.setSaveEnabled(false);grid.setFastScrollAlwaysVisible(false);body.addView(grid,new FrameLayout.LayoutParams(-1,-1));
        channelView=new ListView(this);channelView.setTag("chat-folders-rows");channelView.setDivider(new android.graphics.drawable.ColorDrawable(color(R.color.gallery_outline)));channelView.setDividerHeight(1);channelView.setPadding(dp(16),0,dp(16),dp(16));channelView.setClipToPadding(false);body.addView(channelView,new FrameLayout.LayoutParams(-1,-1));channelView.setVisibility(View.GONE);
        emptyPanel = new LinearLayout(this);
        emptyPanel.setOrientation(LinearLayout.VERTICAL);
        emptyPanel.setGravity(Gravity.CENTER);
        emptyPanel.setPadding(dp(28), dp(20), dp(28), dp(24));
        empty = text("", 16, MUTED);
        empty.setGravity(Gravity.CENTER);
        emptyPanel.addView(empty, new LinearLayout.LayoutParams(-1, -2));
        emptyAction = GalleryUi.button(this, getString(R.string.lib_set_up_connection), true);
        LinearLayout.LayoutParams actionSize = new LinearLayout.LayoutParams(-2, -2);
        actionSize.topMargin = dp(18);
        emptyPanel.addView(emptyAction, actionSize);
        body.addView(emptyPanel, new FrameLayout.LayoutParams(-1, -1));
        emptyPanel.setVisibility(View.GONE);
        page.addView(body, new LinearLayout.LayoutParams(-1,0,1));
        workspace = new GalleryWorkspace(this, page, this::navigate);
        if (downloads) workspace.show(GalleryWorkspace.DOWNLOADS, null);
        content(workspace.view());
        workspace.view().requestFocus();
        updateChrome();
        search.addTextChangedListener(new TextWatcher(){public void beforeTextChanged(CharSequence s,int start,int count,int after){}public void onTextChanged(CharSequence s,int start,int before,int count){finishSelection();clear.setVisibility(s.length()==0?View.GONE:View.VISIBLE);updateSearchScope();handler.removeCallbacks(updateSearch);handler.postDelayed(updateSearch,250);}public void afterTextChanged(Editable e){}});
        search.setOnEditorActionListener((v,action,event)->{if(action==EditorInfo.IME_ACTION_SEARCH){handler.removeCallbacks(updateSearch);refresh();getSystemService(android.view.inputmethod.InputMethodManager.class).hideSoftInputFromWindow(search.getWindowToken(),0);return true;}return false;});
        if(saved==null&&getIntent().hasExtra("initial-filter"))try{applyCollection(MediaFilter.from(getIntent().getBundleExtra("initial-filter")));}catch(IllegalArgumentException invalid){Toast.makeText(this,getString(R.string.lib_filter_apply_error),Toast.LENGTH_SHORT).show();}
        clear.setVisibility(search.length()==0?View.GONE:View.VISIBLE);
        grid.setOnScrollListener(new AbsListView.OnScrollListener(){public void onScrollStateChanged(AbsListView view,int scroll){gridIdle=scroll==SCROLL_STATE_IDLE;if(adapter!=null)adapter.viewport(grid.getFirstVisiblePosition(),grid.getChildCount(),gridIdle);}public void onScroll(AbsListView view,int first,int visible,int total){if(adapter!=null)adapter.viewport(first,visible,gridIdle);}});
        grid.setOnItemClickListener((parent,v,position,id)->{Item item=adapter==null?null:adapter.item(position);if(item!=null&&UiSource.available(this)){if(selectionMode!=null)toggleSelection(item);else open(item);}});
        grid.setOnItemLongClickListener((parent,v,position,id)->{if(grid.dateGesturePending())return true;Item item=adapter==null?null:adapter.item(position);if(item==null||!UiSource.available(this))return false;beginSelection(position);toggleSelection(item);return true;});
    }
    private void updateChrome(){
        updateCollections();
        View source=getWindow().getDecorView().findViewWithTag("source-selector");if(source instanceof Button){((Button)source).setText(UiSource.label(this));source.setContentDescription(getString(R.string.lib_source_description, UiSource.label(this)));}
        String hint = channelsMode ? (UiSource.isTato(this) ? getString(R.string.lib_search_channels) : getString(R.string.lib_search_chats)) : getString(R.string.lib_search_name);
        search.setHint(hint);
        search.setContentDescription(hint);
        boolean enabled=UiSource.available(this);overflow.setEnabled(enabled);search.setEnabled(enabled);channelControl.setEnabled(enabled);filters.setEnabled(enabled&&!channelsMode);
        updateSearchScope();updateChannelLabel();updateFilterLabel();updateSyncControl();
    }
    private void updateSearchScope(){
        searchBoth.setVisibility(!UiSource.isLocal(this)&&!channelsMode&&!downloads&&!search.getText().toString().trim().isEmpty()?View.VISIBLE:View.GONE);
    }
    private void navigate(String destination) {
        if (!GalleryWorkspace.usable(this)) return;
        finishSelection();
        rememberViewport();
        switch (destination) {
            case GalleryWorkspace.SAVED:
                showSavedDirectory();
                return;
            case GalleryWorkspace.SOURCES:
                showSources();
                return;
            case GalleryWorkspace.DOWNLOADS:
                if (UiSource.isLocal(this)) {
                    workspace.show(destination, GalleryWorkspace.directory(this, getString(R.string.lib_downloads), getString(R.string.lib_on_device), rows ->
                            GalleryWorkspace.link(this, rows, getString(R.string.lib_open_files), getString(R.string.lib_imported_offline),
                                    () -> navigate(GalleryWorkspace.LIBRARY)), this::showSettings));
                } else {
                    startActivityForResult(sourceIntent(DownloadsActivity.class)
                            .putExtra(GalleryWorkspace.SECTION, GalleryWorkspace.DOWNLOADS), GalleryWorkspace.DOWNLOAD_REQUEST);
                }
                return;
            case "import":
                if (UiSource.isLocal(this)) startActivity(sourceIntent(LocalImportActivity.class));
                return;
            case "visual":
                if (!BuildConfig.LITE_EDITION && !UiSource.isLocal(this)) startActivity(sourceIntent(VisualActivity.class));
                return;
            default:
                restoreLibraryFilter();
        }
        boolean nextChannels = "channels".equals(destination) && !UiSource.isLocal(this);
        if (nextChannels != channelsMode) {
            if (nextChannels) {
                mediaQuery = search.getText().toString();
                search.setText("");
            } else search.setText(mediaQuery);
        }
        channelsMode = nextChannels;
        downloads = GalleryWorkspace.DOWNLOAD_FILES.equals(destination) && !UiSource.isLocal(this);
        workspace.show(downloads ? GalleryWorkspace.DOWNLOADS : GalleryWorkspace.LIBRARY, null);
        updateChrome();
        refresh();
    }

    private void showSources() {
        workspace.show(GalleryWorkspace.SOURCES, GalleryConnections.page(this, key ->
                        UiSource.select(this, key, GalleryWorkspace.SOURCES, () -> {
                            sourceChanged();
                            showSources();
                        }), () -> navigate(GalleryWorkspace.LIBRARY),
                () -> {
                    if (UiSource.isLocal(this)) navigate("import");
                    else showConnectionOptions();
                }, this::showSettings));
    }

    private void showSavedDirectory() {
        workspace.show(GalleryWorkspace.SAVED, GalleryWorkspace.directory(this, getString(R.string.lib_saved), UiSource.label(this), rows -> {
            String[] names = {getString(R.string.lib_favorites), getString(R.string.lib_watch_later), getString(R.string.lib_continue_watching), getString(R.string.lib_archived), getString(R.string.lib_history),
                    getString(R.string.lib_albums_and_tags), getString(R.string.lib_saved_filters)};
            for (int index = 0; index < names.length; index++) {
                int choice = index + 1;
                GalleryWorkspace.link(this, rows, names[index], "", () -> activateSaved(choice));
            }
        }, this::showSettings));
    }

    private void activateSaved(int choice) {
        if (choice == 7) {
            SavedCollectionsUi.list(this, state, filter -> {
                prepareSavedGrid();
                applyCollection(filter);
            }, false);
            return;
        }
        if (choice == 6) {
            GalleryUi.menu(this, getString(R.string.lib_albums_and_tags), new String[]{getString(R.string.lib_albums), getString(R.string.lib_tags)}, this::choosePersonalGroup);
            return;
        }
        prepareSavedGrid();
        selectCollection(choice);
    }

    private void prepareSavedGrid() {
        if (returnFromSaved == null) {
            savePreferences();
            returnFromSaved = currentFilter();
            if (downloads) returnFromSaved.availability = offline ? 1 : advanced.availability;
            if (channelsMode) {
                returnFromSaved.query = mediaQuery;
                search.setText(mediaQuery);
            }
        }
        finishSelection();
        rememberViewport();
        handler.removeCallbacks(updateSearch);
        channelsMode = false;
        downloads = false;
        setFilterVariables(new MediaFilter());
        workspace.show(GalleryWorkspace.SAVED, null);
        updateChrome();
    }

    private void restoreLibraryFilter() {
        if (returnFromSaved == null) return;
        MediaFilter filter = returnFromSaved;
        returnFromSaved = null;
        setFilterVariables(filter);
    }

    private void setFilterVariables(MediaFilter filter) {
        advanced = filter.copy();
        channelId = filter.channel;
        type = filter.type;
        offline = filter.availability == 1;
        duplicates = filter.duplicates;
        from = filter.from;
        until = filter.until;
        search.setText(filter.query);
        handler.removeCallbacks(updateSearch);
    }

    private void loadPreferences() {
        preferences = state.preferences;
        chatFolderId = preferences.getLong(navigationKey("chat-folder-id"), 0);
        stackResends = preferences.getBoolean(navigationKey("stack-resends"), false);
        channelId = preferences.getInt(navigationKey("channel"), 0);
        type = preferences.getInt(navigationKey("type"), 0);
        columns = preferences.getInt(navigationKey("columns"), desktopNavigation ? 6 : 3);
        if (columns != 3 && columns != 4 && columns != 6) columns = 3;
        offline = preferences.getBoolean(navigationKey("offline"), false);
        duplicates = preferences.getBoolean(navigationKey("duplicates"), false);
        from = preferences.getLong(navigationKey("from"), 0);
        until = preferences.getLong(navigationKey("until"), 0);
        advanced.albumId = preferences.getLong(navigationKey("albumId"), 0);
        advanced.tagId = preferences.getLong(navigationKey("tagId"), 0);
        advanced.recent = preferences.getBoolean(navigationKey("recent"), false);
        advanced.availability = preferences.getInt(navigationKey("availability"), 0);
        advanced.watched = preferences.getInt(navigationKey("watched"), 0);
        advanced.sort = preferences.getInt(navigationKey("sort"), 0);
        advanced.shape = preferences.getInt(navigationKey("shape"), 0);
        advanced.format = preferences.getInt(navigationKey("format"), 0);
        advanced.collection = preferences.getInt(navigationKey("collection"), 0);
        advanced.archive = preferences.getInt(navigationKey("archive"), 0);
        advanced.minBytes = preferences.getLong(navigationKey("minBytes"), 0);
        advanced.maxBytes = preferences.getLong(navigationKey("maxBytes"), 0);
        advanced.minSeconds = preferences.getLong(navigationKey("minSeconds"), 0);
        advanced.maxSeconds = preferences.getLong(navigationKey("maxSeconds"), 0);
        try { advanced.check(); }
        catch (IllegalArgumentException invalid) { advanced = new MediaFilter(); }
    }
    private void sourceChanged(){
        if(state==null||state.key.equals(UiSource.key(this)))return;
        personalContext++;undo.clear();finishSelection();rememberViewport();savePreferences();
        returnFromSaved = null;
        workspace.show(GalleryWorkspace.LIBRARY, null);revision++;handler.removeCallbacks(updateSearch);handler.removeCallbacks(updateCatalogue);
        if(adapter!=null){adapter.close();adapter=null;}grid.setAdapter(null);channelList=new ArrayList<>();chatFolders=new ChatFolders.Snapshot();chatStatus=new HashMap<>();filterKey="";viewportKey="";restoreViewport=false;selectionViewport=null;refreshInFlight=refreshAgain=false;advanced=new MediaFilter();
        try{state=State.get(this,UiSource.key(this));getIntent().putExtra("source",state.key);}catch(Exception unavailable){status.setText(getString(R.string.lib_source_open_error));return;}
        channelsMode=downloads=false;
        loadPreferences();grid.setNumColumns(columns);mediaQuery=preferences.getString(navigationKey("query"),"");search.setText(mediaQuery);updateChrome();loadChannels();refresh();
    }
    private void updateChannelLabel(){
        if (UiSource.isLocal(this)) {
            channelControl.setText(getString(R.string.lib_import_files));
            channelControl.setContentDescription(getString(R.string.lib_import_files));
            return;
        }
        String name=(UiSource.isTato(this)?getString(R.string.lib_all_channels):getString(R.string.lib_all_chats));
        if(channelsMode){
            ChatFolders.Folder folder=chatFolders.folders.get(chatFolderId);
            if(folder!=null)name=folder.name;
            channelControl.setText(name);
            channelControl.setContentDescription(getString(R.string.lib_chat_folders_description, name));
            return;
        }
        for(Source.Channel c:channelList)if(c.id==channelId){name=c.title;break;}
        channelControl.setText(name);channelControl.setContentDescription(getString(R.string.lib_choose_channel_description, name));
    }
    private void updateCollections(){
        if(title==null)return;final int generation=++collectionTitleRevision;String[] names={getString(R.string.lib_library),getString(R.string.lib_favorites),getString(R.string.lib_watch_later),getString(R.string.lib_continue_watching)};
        String label=channelsMode?(UiSource.isTato(this)?getString(R.string.lib_channels):getString(R.string.lib_chats)):advanced.recent?getString(R.string.lib_history):advanced.albumId>0?getString(R.string.lib_album):advanced.tagId>0?getString(R.string.lib_tag):advanced.archive==1?getString(R.string.lib_archived):advanced.collection>0?names[advanced.collection]:downloads?getString(R.string.lib_saved_files):getString(R.string.lib_library);
        title.setText(label);
        title.setContentDescription(label);
        if(!channelsMode&&!advanced.recent&&(advanced.albumId>0||advanced.tagId>0)){
            final State origin=state;final long expected=unlockEpoch();final int kind=advanced.albumId>0?0:1;final long id=kind==0?advanced.albumId:advanced.tagId;
            origin.database.execute(()->{try{PersonalLibrary.Group group=origin.library.personal.group(kind,id);runOnUiThread(()->{if(state!=origin||generation!=collectionTitleRevision||isDestroyed()||!state.unlocked||!biometricCurrent(expected))return;String name=group==null?(kind==0?getString(R.string.lib_deleted_album):getString(R.string.lib_deleted_tag)):group.name;title.setText(name);title.setContentDescription(name);});}catch(Exception ignored){}});
        }
    }
    private void selectCollection(int n) {
        finishSelection();
        rememberViewport();
        boolean wasRecent = advanced.recent;
        advanced.albumId = advanced.tagId = 0;
        advanced.recent = n == 5;
        advanced.collection = n < 4 ? n : 0;
        advanced.archive = n == 4 ? 1 : 0;
        if (advanced.recent) { advanced.sort = 6; from = until = 0; }
        else if (wasRecent) { advanced.sort = 0; from = until = 0; }
        savePreferences();
        updateCollections();
        updateFilterLabel();
        refresh();
        if (advanced.recent) {
            State origin = state;
            origin.database.execute(() -> {
                try {
                    boolean offer = !origin.library.personal.historyEnabled()
                            && origin.library.count(currentRecentFilter()) == 0;
                    runOnUiThread(() -> {
                        if (offer && state == origin && advanced.recent && GalleryWorkspace.usable(this)) {
                            PersonalUi.historySettings(this, origin, this::refresh);
                        }
                    });
                } catch (Exception ignored) { }
            });
        }
    }
    private static MediaFilter currentRecentFilter(){MediaFilter filter=new MediaFilter();filter.recent=true;return filter;}
    private void choosePersonalGroup(int kind) {
        State origin = state;
        PersonalUi.groups(this, origin, kind, group -> {
            if (group == null || state != origin || !GalleryWorkspace.usable(this)) return;
            prepareSavedGrid();
            MediaFilter filter = new MediaFilter();
            filter.albumId = kind == 0 ? group.id : 0;
            filter.tagId = kind == 1 ? group.id : 0;
            applyCollection(filter);
        });
    }
    private void applyCollection(MediaFilter filter) {
        finishSelection();
        rememberViewport();
        setFilterVariables(filter);
        downloads = channelsMode = false;
        savePreferences();
        updateChrome();
        refresh();
    }

    private void showOverflow() {
        List<String> labels = new ArrayList<>();
        List<Runnable> actions = new ArrayList<>();
        if (!UiSource.isLocal(this)) {
            labels.add(SyncService.running(state.key) ? getString(R.string.lib_pause_sync) : getString(R.string.lib_update));
            actions.add(() -> toggleSync(channelsMode ? 0 : selectedChannel()));
            labels.add(UiSource.isTato(this) ? getString(R.string.lib_browse_channels) : getString(R.string.lib_browse_chats));
            actions.add(() -> navigate("channels"));
            labels.add(getString(R.string.lib_update_status));
            actions.add(() -> {
                if (channelId == 0) { navigate("channels"); loadChannels(); }
                else showSyncDetail(channelId);
            });
            if (!BuildConfig.LITE_EDITION) {
                labels.add(getString(R.string.lib_visual_analysis));
                actions.add(() -> navigate("visual"));
            }
        }
        if (!channelsMode) {
            if (advanced.collection > 0 || advanced.recent || advanced.archive == 1 || advanced.albumId > 0 || advanced.tagId > 0) {
                labels.add(getString(R.string.lib_view_full_library));
                actions.add(() -> {
                    navigate(GalleryWorkspace.LIBRARY);
                    selectCollection(0);
                });
            }
            labels.add(getString(R.string.lib_grid));
            actions.add(this::chooseLayout);
            labels.add(getString(R.string.lib_select_files));
            actions.add(this::beginSelection);
            if (!UiSource.isLocal(this)) {
                labels.add(stackResends ? getString(R.string.lib_show_forwards_separately) : getString(R.string.lib_stack_forwards));
                actions.add(() -> {
                    finishSelection();
                    rememberViewport();
                    stackResends = !stackResends;
                    savePreferences();
                    refresh();
                });
            }
            if (advanced.recent) {
                labels.add(getString(R.string.lib_history_options));
                actions.add(() -> PersonalUi.historySettings(this, state, this::refresh));
            }
        }
        GalleryUi.menu(this, getString(R.string.lib_library_options), labels.toArray(new String[0]), n -> actions.get(n).run());
    }
    private void toggleSync(int channel){
        if(SyncService.running(state.key))SyncService.pause(this,state.key);else SyncService.start(this,state.key,channel);
        updateSyncControl();
    }
    private void beginSelection(){beginSelection(grid.getFirstVisiblePosition());}
    private void beginSelection(int position){
        if(selectionMode!=null)return;selectionMode=startActionMode(new ActionMode.Callback(){
            public boolean onCreateActionMode(ActionMode mode,Menu menu){ImageButton actions=GalleryUi.icon(MainActivity.this,R.drawable.ic_gallery_more,getString(R.string.lib_selection_actions));actions.setOnClickListener(v->selectionActions());menu.add(getString(R.string.lib_actions)).setActionView(actions).setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS);return true;}
            public boolean onPrepareActionMode(ActionMode mode,Menu menu){return false;}
            public boolean onActionItemClicked(ActionMode mode,MenuItem item){return false;}
            public void onDestroyActionMode(ActionMode mode){
                selected.clear();selectionMode=null;selectionBusy=false;
                if(stackResends)keepSelectionViewport(grid.getFirstVisiblePosition());
                if(adapter!=null)adapter.selection(selected);
                if(stackResends&&!isFinishing())refresh();
            }
        });if(selectionMode!=null){
            selectionMode.setTitle(getString(R.string.lib_select_files));
            if(stackResends){keepSelectionViewport(position);refresh();}
        }
    }
    private void keepSelectionViewport(int position){
        selectionViewport=null;
        if(adapter==null||channelsMode)return;
        MediaFilter visible=adapter.snapshot(),target=currentFilter();
        if(visible.stacked==target.stacked)return;
        visible.stacked=target.stacked;
        String key=target.key();
        if(!visible.key().equals(key))return;
        View tile=grid.getChildAt(position-grid.getFirstVisiblePosition());
        if(tile!=null)selectionViewport=new SelectionViewport(key,adapter.item(position),position,tile.getTop());
    }
    private void toggleSelection(Item item){
        if(selectionBusy)return;beginSelection();if(selectionMode==null)return;if(selected.containsKey(item.key()))selected.remove(item.key());else if(selected.size()<1000)selected.put(item.key(),item);else Toast.makeText(this,getString(R.string.lib_selection_limit),Toast.LENGTH_SHORT).show();selectionMode.setTitle(getResources().getQuantityString(R.plurals.lib_selected_count, selected.size(), selected.size()));adapter.selection(selected);
    }
    private void finishSelection(){if(selectionMode!=null)selectionMode.finish();}
    private void selectionActions(){
        if(selected.isEmpty()){Toast.makeText(this,getString(R.string.lib_selection_tap_files),Toast.LENGTH_SHORT).show();return;}if(selectionBusy)return;
        boolean archived=advanced.archive==1,local=UiSource.isLocal(this);
        String[] labels={getString(R.string.lib_download),getString(R.string.lib_add_favorites),getString(R.string.lib_watch_later),getString(R.string.lib_mark_watched),archived?getString(R.string.lib_show_in_library):getString(R.string.lib_archive),getString(R.string.lib_clear_marks),selected.size()==1?(local?getString(R.string.lib_open_file):getString(R.string.lib_file_options)):getString(R.string.lib_cancel_selection),getString(R.string.lib_albums),getString(R.string.lib_tags)};
        String[] actions={"download","favorite","later","viewed",archived?"unarchive":"archive"};
        GalleryUi.menu(this,getResources().getQuantityString(R.plurals.lib_selected_count, selected.size(), selected.size()),local?Arrays.copyOfRange(labels,1,labels.length):labels,choice->{int n=choice+(local?1:0);if(n<5)applySelected(actions[n]);else if(n==5)GalleryUi.menu(this,getString(R.string.lib_clear_marks),new String[]{getString(R.string.lib_remove_favorites),getString(R.string.lib_remove_watch_later),getString(R.string.lib_mark_unwatched),getString(R.string.lib_show_in_library)},k->applySelected(new String[]{"unfavorite","unlater","unviewed","unarchive"}[k]));else if(n==7||n==8){final State origin=state;PersonalUi.memberships(this,origin,new ArrayList<>(selected.values()),n==7?0:1,()->{if(state==origin){finishSelection();refresh();}});}else if(selected.size()==1){Item item=selected.values().iterator().next();finishSelection();if(local)open(item);else actions(item);}else finishSelection();});
    }
    private void applySelected(String action){
        if(selected.isEmpty()||selectionBusy)return;final State origin=state;final List<Item> batch=new ArrayList<>(selected.values());final long expected=unlockEpoch();final int context=personalContext;selectionBusy=true;
        origin.database.execute(()->{try{if(!origin.unlocked||origin.maintenance||!Profiles.active(this))throw new SecurityException();PersonalLibrary.Change change=action.equals("download")?null:origin.library.personal.change(batch,action);int applied=change==null?origin.library.enqueueSelection(batch):change.applied;
            runOnUiThread(()->{if(!personalCurrent(origin,expected,context))return;selectionBusy=false;finishSelection();boolean launched=!action.equals("download")||applied==0||DownloadService.wake(this,origin.key);if(change==null)Toast.makeText(this,launched?getResources().getQuantityString(R.plurals.lib_queued_files, applied, applied):getString(R.string.lib_queue_saved),Toast.LENGTH_SHORT).show();else undo.show(origin,change,getResources().getQuantityString(R.plurals.lib_applied_files, applied, applied),expanded?16:72,this::refresh);refresh();});
        }catch(Exception error){runOnUiThread(()->{
            if(!personalCurrent(origin,expected,context))return;
            selectionBusy=false;
            Toast.makeText(this,OrganizationError.message(this,error,R.string.lib_selection_error),Toast.LENGTH_LONG).show();
        });}});
    }
    private String syncLabel(Library.ChatStatus value){
        if (value == null) return getString(R.string.lib_sync_pending);
        if (value.state == 1) {
            if (SyncService.currentChannel(state.key) == value.channel && SyncService.running(state.key)) {
                return getString(value.complete ? R.string.lib_sync_checking_new : R.string.lib_sync_checking_history);
            }
            return getString(value.cursor > 0 ? R.string.lib_sync_interrupted_saved : R.string.lib_sync_interrupted);
        }
        if (value.state == 2) return getString(value.cursor > 0 ? R.string.lib_sync_paused_saved : R.string.lib_sync_paused);
        if (value.state == 3) return getString(R.string.lib_sync_interrupted_error);
        return getString(value.scanning ? R.string.lib_sync_new_pending
                : value.complete ? R.string.lib_sync_history_indexed : R.string.lib_sync_history_pending);
    }
    private void showSyncDetail(int channel) {
        final State origin = state;
        origin.database.execute(() -> {
            try {
                Library.ChatStatus value = origin.library.chatStatuses().get(channel);
                runOnUiThread(() -> {
                    if (state != origin || isDestroyed() || !origin.unlocked || !biometricCurrent(unlockEpoch())) return;
                    String name = getString(R.string.lib_chat_status);
                    for (Source.Channel row : channelList) if (row.id == channel) name = row.title;
                    String detail = value == null ? getString(R.string.lib_sync_no_confirmed_page) : syncDetail(value);
                    if (SyncService.showChatMessage(origin.key)) {
                        detail += "\n\n" + SyncService.message(this, origin.key);
                    }
                    AlertDialog dialog = new SecureDialogs.Builder(this).setTitle(name).setMessage(detail)
                            .setNegativeButton(getString(R.string.lib_close), null)
                            .setPositiveButton(SyncService.running(origin.key) ? getString(R.string.lib_pause_sync) : getString(R.string.lib_update_chat), (d,w) -> {
                                if (SyncService.running(origin.key)) SyncService.pause(this, origin.key);
                                else SyncService.start(this, origin.key, channel);
                            }).create();
                    trackPrivateDialog(dialog);
                    dialog.show();
                });
            } catch (Exception error) {
                runOnUiThread(() -> Toast.makeText(this, getString(R.string.lib_read_status_error), Toast.LENGTH_SHORT).show());
            }
        });
    }

    private String syncDetail(Library.ChatStatus value) {
        String indexed = getResources().getQuantityString(R.plurals.lib_indexed_items,
                (int) Math.min(value.count, Integer.MAX_VALUE), value.count);
        StringBuilder detail = new StringBuilder(indexed).append('\n').append(syncLabel(value));
        if (value.oldest > 0) detail.append('\n').append(getString(R.string.lib_sync_oldest_date, date(value.oldest)));
        if (value.boundary > 0) detail.append('\n').append(getString(R.string.lib_sync_confirmed_batch, date(value.boundary)));
        if (value.updated > 0) {
            String updated = java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.SHORT,
                    java.text.DateFormat.SHORT).format(new Date(value.updated));
            detail.append('\n').append(getString(R.string.lib_sync_last_activity, updated));
        }
        return detail.append("\n\n").append(getString(value.cursor > 0 || value.scanning
                ? R.string.lib_sync_resume : R.string.lib_sync_update_explained))
                .append(' ').append(getString(R.string.lib_sync_unknown_total)).toString();
    }
    private static String date(long seconds){return java.text.DateFormat.getDateInstance(java.text.DateFormat.MEDIUM).format(new Date(seconds*1000));}
    private void restoreViewerAnchor(int result,Intent data){
        if(result!=RESULT_OK||data==null||state==null||!state.key.equals(data.getStringExtra("source")))return;
        // The first visible item and its pixel offset were captured before opening the viewer.
        refresh();
    }
    private int selectedChannel(){return channelId;}
    private String navigationKey(String key) {
        return DesktopNavigation.key(desktopNavigation, key);
    }
    private void savePreferences() {
        if (returnFromSaved != null) return;
        try {
            preferences.edit()
                    .putLong(navigationKey("chat-folder-id"), chatFolderId)
                    .putBoolean(navigationKey("stack-resends"), stackResends)
                    .putLong(navigationKey("albumId"), advanced.albumId)
                    .putLong(navigationKey("tagId"), advanced.tagId)
                    .putBoolean(navigationKey("recent"), advanced.recent)
                    .putInt(navigationKey("archive"), advanced.archive)
                    .putInt(navigationKey("collection"), advanced.collection)
                    .putString(navigationKey("query"), channelsMode ? mediaQuery : search == null ? "" : search.getText().toString())
                    .putInt(navigationKey("channel"), channelId)
                    .putInt(navigationKey("type"), type)
                    .putInt(navigationKey("columns"), columns)
                    .putBoolean(navigationKey("offline"), offline)
                    .putBoolean(navigationKey("duplicates"), duplicates)
                    .putLong(navigationKey("from"), from)
                    .putLong(navigationKey("until"), until)
                    .putInt(navigationKey("availability"), advanced.availability)
                    .putInt(navigationKey("watched"), advanced.watched)
                    .putInt(navigationKey("sort"), advanced.sort)
                    .putInt(navigationKey("shape"), advanced.shape)
                    .putInt(navigationKey("format"), advanced.format)
                    .putLong(navigationKey("minBytes"), advanced.minBytes)
                    .putLong(navigationKey("maxBytes"), advanced.maxBytes)
                    .putLong(navigationKey("minSeconds"), advanced.minSeconds)
                    .putLong(navigationKey("maxSeconds"), advanced.maxSeconds)
                    .apply();
        } catch (RuntimeException failure) {
            Toast.makeText(this, getString(R.string.lib_save_filters_error), Toast.LENGTH_LONG).show();
        }
    }
    private void setChannels(List<Source.Channel> list){channelList=new ArrayList<>();channelList.add(new Source.Channel(0,(UiSource.isTato(this)?getString(R.string.lib_all_channels):getString(R.string.lib_all_chats))));channelList.addAll(list);boolean found=channelId==0;for(Source.Channel c:list)if(c.id==channelId)found=true;if(!found)channelList.add(new Source.Channel(channelId,UiSource.isTato(this)?getString(R.string.lib_unknown_channel):getString(R.string.lib_unknown_chat)));updateChannelLabel();if(channelsMode)renderChannels();}
    private View channelRow(Source.Channel channel,View recycled){
        LinearLayout row=recycled instanceof LinearLayout?(LinearLayout)recycled:new LinearLayout(this);row.removeAllViews();row.setGravity(Gravity.CENTER_VERTICAL);row.setPadding(dp(4),dp(12),dp(8),dp(12));
        ImageView image=new ImageView(this);image.setImageResource(R.drawable.ic_gallery_channels);image.setImageTintList(android.content.res.ColorStateList.valueOf(MUTED));image.setPadding(dp(10),dp(10),dp(10),dp(10));image.setBackground(GalleryUi.background(color(R.color.gallery_surface_container),dp(12)));row.addView(image,new LinearLayout.LayoutParams(dp(44),dp(44)));
        LinearLayout copy=new LinearLayout(this);copy.setOrientation(LinearLayout.VERTICAL);copy.setPadding(dp(14),0,dp(8),0);TextView name=text(channel.title,16,FG);name.setMaxLines(2);name.setEllipsize(TextUtils.TruncateAt.END);copy.addView(name);Library.ChatStatus progress=chatStatus.get(channel.id);copy.addView(text(progress==null?UiSource.label(this):getResources().getQuantityString(R.plurals.lib_indexed_status, (int) Math.min(progress.count, Integer.MAX_VALUE), progress.count, syncLabel(progress)),12,MUTED));if(progress!=null&&progress.oldest>0)copy.addView(text(getString(R.string.lib_indexed_from, date(progress.oldest)),12,MUTED));row.addView(copy,new LinearLayout.LayoutParams(0,-2,1));
        if(channel.id==channelId){ImageView selected=new ImageView(this);selected.setImageResource(R.drawable.ic_gallery_check);selected.setImageTintList(android.content.res.ColorStateList.valueOf(ACCENT));row.addView(selected,new LinearLayout.LayoutParams(dp(24),dp(24)));}
        boolean pinned=chatFolders.pins.contains(channel.id);
        if(pinned){
            TextView mark=text(getString(R.string.lib_pinned),11,MUTED);
            mark.setPadding(0,0,dp(8),0);
            row.addView(mark);
        }
        row.setContentDescription(getString(pinned ? R.string.lib_pinned_description : R.string.lib_pair_description, channel.title, UiSource.label(this)));return row;
    }
    private List<Source.Channel> filteredChannels(String query,boolean includeAll){
        return chatFolders.filter(channelList,query,includeAll,includeAll?0:chatFolderId);
    }
    private void renderChannels(){
        List<Source.Channel> rows=filteredChannels(search.getText().toString(),false);
        channelView.setAdapter(new BaseAdapter(){public int getCount(){return rows.size();}public Object getItem(int p){return rows.get(p);}public long getItemId(int p){return rows.get(p).id;}public View getView(int p,View recycled,ViewGroup parent){return channelRow(rows.get(p),recycled);}});
        channelView.setOnItemLongClickListener((p,v,position,id)->{showChatOptions(rows.get(position));return true;});
        channelView.setOnItemClickListener((p,v,position,id)->{channelId=rows.get(position).id;savePreferences();navigate("library");});
        grid.setVisibility(View.GONE);channelView.setVisibility(rows.isEmpty()?View.GONE:View.VISIBLE);emptyPanel.setVisibility(rows.isEmpty()?View.VISIBLE:View.GONE);
        emptyAction.setVisibility(rows.isEmpty()?View.VISIBLE:View.GONE);
        emptyAction.setText(getString(R.string.lib_update_library));
        emptyAction.setOnClickListener(view -> toggleSync(0));
        empty.setText(search.getText().toString().trim().isEmpty()
            ?chatFolders.folders.containsKey(chatFolderId)?getString(R.string.lib_empty_chat_folder)
                :getString(R.string.lib_channels_empty)
            :getString(R.string.lib_no_matching_chats));
        String message = SyncService.message(this, state.key);
        int count = rows.size();
        String summary = getResources().getQuantityString(UiSource.isTato(this) ? R.plurals.lib_channel_count
                : R.plurals.lib_chat_count, count, count, UiSource.label(this));
        status.setText(summary + (message == null || message.isEmpty() ? "" : "\n" + message));
    }

    private void showChatFolders(){
        State origin=state;
        long expected=unlockEpoch();
        int context=personalContext;
        List<ChatFolders.Folder> folders=new ArrayList<>(chatFolders.folders.values());
        ChatFolders.Folder currentFolder=chatFolders.folders.get(chatFolderId);
        List<String> labels=new ArrayList<>();
        labels.add(getString(R.string.lib_all));
        for(ChatFolders.Folder folder:folders)labels.add(folder.name);
        labels.add(getString(R.string.lib_create_folder));
        if(currentFolder!=null){labels.add(getString(R.string.lib_rename_folder));labels.add(getString(R.string.lib_delete_folder));}
        GalleryUi.menu(this,"Carpetas de chats",labels.toArray(new String[0]),choice->{
            if(!personalCurrent(origin,expected,context))return;
            if(choice<=folders.size()){
                chatFolderId=choice==0?0:folders.get(choice-1).id;
                savePreferences();updateChannelLabel();renderChannels();
            }else if(choice==folders.size()+1)editChatFolder(null);
            else if(choice==folders.size()+2)editChatFolder(currentFolder);
            else {
                AlertDialog dialog=new SecureDialogs.Builder(this).setTitle(getString(R.string.lib_delete_folder))
                    .setMessage(getString(R.string.lib_delete_folder_info))
                    .setNegativeButton(getString(R.string.lib_cancel),null)
                    .setPositiveButton(getString(R.string.lib_delete),(d,w)->{
                        if(personalCurrent(origin,expected,context))changeChatFolders(()->{origin.library.chatFolders.delete(currentFolder.id);return 0L;},true);
                    }).create();
                trackPrivateDialog(dialog);dialog.show();
            }
        });
    }

    private void editChatFolder(ChatFolders.Folder folder){
        State origin=state;
        long expected=unlockEpoch();
        int context=personalContext;
        EditText name=new EditText(this);
        name.setSingleLine(true);name.setSaveEnabled(false);
        name.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        name.setInputType(android.text.InputType.TYPE_CLASS_TEXT|android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        name.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        name.setFilters(new InputFilter[]{new InputFilter.LengthFilter(60)});
        name.setHint(getString(R.string.lib_folder_name));
        if(folder!=null)name.setText(folder.name);
        LinearLayout box=new LinearLayout(this);box.setPadding(dp(20),0,dp(20),0);box.addView(name,new LinearLayout.LayoutParams(-1,-2));
        AlertDialog dialog=new SecureDialogs.Builder(this).setTitle(folder==null?getString(R.string.lib_create_folder):getString(R.string.lib_rename_folder))
            .setView(box).setNegativeButton(getString(R.string.lib_cancel),null).setPositiveButton(getString(R.string.lib_save),(d,w)->{
                if(!personalCurrent(origin,expected,context))return;
                String proposed=name.getText().toString();
                changeChatFolders(()->origin.library.chatFolders.save(folder==null?0:folder.id,proposed),true);
            }).create();
        trackPrivateDialog(dialog);dialog.show();
    }

    private void showChatOptions(Source.Channel channel){
        State origin=state;
        long expected=unlockEpoch();
        int context=personalContext;
        boolean pinned=chatFolders.pins.contains(channel.id);
        GalleryUi.menu(this,channel.title,new String[]{pinned?getString(R.string.lib_unpin):getString(R.string.lib_pin),getString(R.string.lib_folders),getString(R.string.lib_update_status)},choice->{
            if(!personalCurrent(origin,expected,context))return;
            if(choice==0)changeChatFolders(()->{origin.library.chatFolders.pin(channel.id,!pinned);return 0L;},false);
            else if(choice==2)showSyncDetail(channel.id);
            else {
                List<ChatFolders.Folder> folders=new ArrayList<>(chatFolders.folders.values());
                if(folders.isEmpty()){editChatFolder(null);return;}
                String[] labels=new String[folders.size()];
                for(int i=0;i<folders.size();i++){
                    ChatFolders.Folder folder=folders.get(i);
                    labels[i]=getString(folder.channels.contains(channel.id) ? R.string.lib_remove_from_folder : R.string.lib_add_to_folder, folder.name);
                }
                GalleryUi.menu(this,getString(R.string.lib_folders),labels,index->{
                    if(!personalCurrent(origin,expected,context))return;
                    ChatFolders.Folder folder=folders.get(index);
                    changeChatFolders(()->{
                        origin.library.chatFolders.member(folder.id,channel.id,!folder.channels.contains(channel.id));
                        return 0L;
                    },false);
                });
            }
        });
    }

    private void changeChatFolders(java.util.concurrent.Callable<Long> change,boolean selectFolder){
        State origin=state;
        long expected=unlockEpoch();
        int context=personalContext;
        origin.database.execute(()->{
            if(!personalCurrent(origin,expected,context)||origin.maintenance)return;
            try{
                long folder=change.call();
                ChatFolders.Snapshot snapshot=origin.library.chatFolders.snapshot();
                runOnUiThread(()->{
                    if(!personalCurrent(origin,expected,context))return;
                    chatFolders=snapshot;
                    if(selectFolder){chatFolderId=folder;savePreferences();}
                    updateChannelLabel();if(channelsMode)renderChannels();
                });
            }catch(Exception error){
                runOnUiThread(()->{if(personalCurrent(origin,expected,context))Toast.makeText(this,OrganizationError.message(this, error, R.string.org_chat_save_failed),Toast.LENGTH_LONG).show();});
            }
        });
    }
    private void showChannels(){
        Dialog dialog=new SecureDialogs.Dialog(this);if(!desktopNavigation)dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        LinearLayout panel=new LinearLayout(this);panel.setOrientation(LinearLayout.VERTICAL);panel.setPadding(dp(20),dp(20),dp(20),dp(12));panel.setBackground(GalleryUi.background(color(R.color.gallery_surface_container),dp(24)));
        panel.addView(text(getString(R.string.lib_choose_channel),22,FG));EditText query=new EditText(this);query.setSingleLine(true);query.setTextSize(16);query.setHint(getString(R.string.lib_search_channel));query.setContentDescription(getString(R.string.lib_search_channel));panel.addView(query,new LinearLayout.LayoutParams(-1,dp(56)));
        ListView choices=new ListView(this);choices.setDividerHeight(0);panel.addView(choices,new LinearLayout.LayoutParams(-1,dp(340)));
        Runnable bind=()->{List<Source.Channel> rows=filteredChannels(query.getText().toString(),true);choices.setAdapter(new BaseAdapter(){public int getCount(){return rows.size();}public Object getItem(int p){return rows.get(p);}public long getItemId(int p){return rows.get(p).id;}public View getView(int p,View recycled,ViewGroup parent){return channelRow(rows.get(p),recycled);}});choices.setOnItemClickListener((p,v,position,id)->{finishSelection();channelId=rows.get(position).id;savePreferences();updateChannelLabel();dialog.dismiss();refresh();});};
        query.addTextChangedListener(new TextWatcher(){public void beforeTextChanged(CharSequence s,int st,int count,int after){}public void onTextChanged(CharSequence s,int st,int before,int count){bind.run();}public void afterTextChanged(Editable e){}});bind.run();
        Button browse = GalleryUi.button(this, UiSource.isTato(this) ? getString(R.string.lib_browse_channels) : getString(R.string.lib_browse_chats), false);
        browse.setOnClickListener(view -> {
            dialog.dismiss();
            navigate("channels");
        });
        panel.addView(browse, new LinearLayout.LayoutParams(-1,dp(48)));
        Button close=button(getString(R.string.lib_close));close.setOnClickListener(v->dialog.dismiss());panel.addView(close,new LinearLayout.LayoutParams(-1,dp(48)));dialog.setContentView(panel);dialog.show();dialog.getWindow().setBackgroundDrawableResource(android.R.color.transparent);dialog.getWindow().setGravity(Gravity.BOTTOM);dialog.getWindow().setLayout(-1,-2);
    }
    private void showSettings() {
        GallerySettings.show(this, this::showSources, rows -> {
            GalleryWorkspace.link(this, rows, getString(R.string.lib_grid), getString(R.string.lib_resize_thumbnails), this::chooseLayout);
            GalleryWorkspace.link(this, rows, getString(R.string.lib_storage), getString(R.string.lib_encrypted_cache_and_copies), this::storage);
        }, this::help);
    }

    private void showConnectionOptions() {
        String[] actions = {getString(R.string.lib_open_connector), getString(R.string.lib_authorize_connection), getString(R.string.lib_update_library)};
        GalleryUi.menu(this, UiSource.label(this, state.key), actions, selected -> {
            if (selected == 0) openConnector();
            else if (selected == 1) authorizeConnector();
            else toggleSync(0);
        });
    }

    private String authorizationSource;
    private void openConnector(){if(desktopNavigation){DesktopSharing.phoneOnly(this);return;}try{String pkg=UiSource.isTato(this)?"org.im.ttalk.lab":TelegramSource.PACKAGE;Intent launch=BuildConfig.ISOLATED_CLIENT&&!UiSource.isTato(this)?new Intent().setComponent(new ComponentName(pkg,"local.ttlab.telegram.MainActivity")):getPackageManager().getLaunchIntentForPackage(pkg);if(launch==null||!Profiles.active(this))throw new android.content.ActivityNotFoundException();startActivity(launch);}catch(android.content.ActivityNotFoundException|SecurityException unavailable){String connector=BuildConfig.ISOLATED_CLIENT?getString(R.string.lib_source_connector):UiSource.isTato(this)?getString(R.string.lib_tato_connector):getString(R.string.lib_telegram_connector);Toast.makeText(this,getString(R.string.lib_connector_required, connector),Toast.LENGTH_LONG).show();}}
    private void authorizeConnector(){if(desktopNavigation){DesktopSharing.phoneOnly(this);return;}if(state==null||!state.unlocked||!Profiles.active(this))return;authorizationSource=state.key;try{boolean tato=UiSource.isTato(this);Intent intent=new Intent().setComponent(new ComponentName(tato?"org.im.ttalk.lab":TelegramSource.PACKAGE,tato?"local.ttlab.tato.GalleryAuthorizeActivity":"local.ttlab.telegram.AuthorizeActivity"));if(!tato)intent.setAction("local.ttlab.telegram.AUTHORIZE");startActivityForResult(intent,73);}catch(android.content.ActivityNotFoundException|SecurityException unavailable){authorizationSource=null;Toast.makeText(this,getString(R.string.lib_authorization_open_error),Toast.LENGTH_LONG).show();}}
    @Override protected void onActivityResult(int request,int result,Intent data){super.onActivityResult(request,result,data);
        if (request == GalleryWorkspace.DOWNLOAD_REQUEST) {
            if (result == RESULT_OK && data != null) pendingSection = GalleryWorkspace.destination(data);
            return;
        }
        if(request==74){restoreViewerAnchor(result,data);return;}if(request!=73)return;String source=authorizationSource;authorizationSource=null;if(result!=RESULT_OK||source==null||state==null||!source.equals(state.key))return;
        if(state.unlocked){SyncService.start(this,state.key,selectedChannel());updateSyncControl();}
        else if(status!=null)status.setText(getString(R.string.lib_connection_authorized));
    }
    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (title == null || state == null) return;
        String incoming = intent.getStringExtra("source");
        if (incoming != null && !incoming.equals(state.key)) {
            try { SourceId.require(incoming); } catch (IllegalArgumentException invalid) { return; }
            UiSource.remember(this, incoming);
            if (SourceId.web(incoming)) {
                UiSource.open(this, incoming, GalleryWorkspace.destination(intent));
                finish();
                return;
            }
            sourceChanged();
        }
        pendingSection = "channels".equals(intent.getStringExtra("section")) ? "channels"
                : GalleryWorkspace.destination(intent);
        if (GalleryWorkspace.usable(this)) applyPendingSection();
    }

    @Override protected void onResume() {
        super.onResume();
        if (adapter != null) adapter.resume();
        if (GalleryWorkspace.usable(this)) {
            if (!loaded) load();
            else {
                reloadChatFolders();
                updateChrome();
                refresh();
            }
            applyPendingSection();
        }
    }

    private void applyPendingSection() {
        if (pendingSection != null) {
            String next = pendingSection;
            pendingSection = null;
            navigate(next);
        } else if (workspace.is(GalleryWorkspace.SOURCES) && workspace.showingOverlay()) showSources();
    }
    @Override protected void onStart(){super.onStart();if(state!=null){IntentFilter filter=new IntentFilter(DownloadService.CHANGED);filter.addAction(SyncService.CHANGED);int flags=Build.VERSION.SDK_INT>=33?Context.RECEIVER_NOT_EXPORTED:0;registerReceiver(changes,filter,"local.ttlab.permission.GALLERY",null,flags);listening=true;}}
    @Override protected void onStop(){if(listening){unregisterReceiver(changes);listening=false;}super.onStop();}
    @Override void onUnlocked(){if(!loaded)load();else{loadChannels();refresh();}applyPendingSection();}
    private void load(){loaded=true;loadChannels();refresh();}
    private void reloadChatFolders(){
        State origin=state;
        long expected=unlockEpoch();
        int context=personalContext;
        origin.database.execute(()->{
            try{
                ChatFolders.Snapshot snapshot=origin.library.chatFolders.snapshot();
                runOnUiThread(()->{
                    if(!personalCurrent(origin,expected,context))return;
                    chatFolders=snapshot;
                    if(chatFolderId!=0&&!snapshot.folders.containsKey(chatFolderId))chatFolderId=0;
                    updateChannelLabel();if(channelsMode)renderChannels();
                });
            }catch(RuntimeException unavailable){ /* Keep the existing chat list usable. */ }
        });
    }
    private void loadChannels(){if(state==null||!state.unlocked)return;final State origin=state;origin.database.execute(()->{try{List<Source.Channel> cached=origin.library.channels();Map<Integer,Library.ChatStatus> progress=origin.library.chatStatuses();ChatFolders.Snapshot organization=origin.library.chatFolders.snapshot();runOnUiThread(()->{if(state==origin&&!isFinishing()&&!isDestroyed()){chatStatus=progress;chatFolders=organization;setChannels(cached);}});}catch(Exception error){runOnUiThread(()->{if(state==origin&&!isDestroyed())status.setText(getString(R.string.lib_read_channels_error));});}});}
    private void updateSyncControl(){if(status!=null&&SyncService.running(state.key))status.setText(getString(R.string.lib_updating));}
    private void updateFilterLabel() {
        if (filters == null) return;
        int count = currentFilter().active();
        filters.setContentDescription(count == 0 ? getString(R.string.lib_filters)
                : getResources().getQuantityString(R.plurals.lib_active_filters, count, count));
        filters.setImageTintList(android.content.res.ColorStateList.valueOf(count > 0 ? ACCENT : FG));
    }
    private void chooseLayout(){new SecureDialogs.Builder(this).setTitle(getString(R.string.lib_grid)).setSingleChoiceItems(new String[]{getString(R.string.lib_grid_comfortable),getString(R.string.lib_grid_balanced),getString(R.string.lib_grid_compact)},columns==3?0:columns==4?1:2,(d,which)->{columns=new int[]{3,4,6}[which];grid.setNumColumns(columns);savePreferences();d.dismiss();}).setNegativeButton(getString(R.string.lib_close),null).show();}
    private MediaFilter currentFilter(){MediaFilter f=advanced.copy();f.desktop=desktopNavigation;f.channel=selectedChannel();f.query=search==null?"":search.getText().toString();f.type=type;f.availability=downloads||offline?1:advanced.availability;f.from=from;f.until=until;f.duplicates=duplicates;f.stacked=stackResends&&selectionMode==null;return f;}
    private void showFilters(){finishSelection();MediaFilterDialog.show(this,currentFilter(),downloads,f->{type=f.type;offline=f.availability==1;duplicates=f.duplicates;from=f.from;until=f.until;advanced=f.copy();savePreferences();updateFilterLabel();updateCollections();refresh();},f->SavedCollectionsUi.name(this,state,0,"",f));}
    private void rememberViewport(){
        if(state==null||state.maintenance||grid==null||grid.getChildCount()==0||adapter==null||channelsMode||filterKey.isEmpty())return;
        viewportKey=filterKey;viewportPosition=grid.getFirstVisiblePosition();viewportTop=grid.getChildCount()>0?grid.getChildAt(0).getTop():0;viewportAnchor=adapter.item(viewportPosition);restoreViewport=true;
        final String key=viewportKey;final int position=viewportPosition,top=viewportTop;final Item anchor=viewportAnchor;
        final State origin=state;origin.database.execute(()->{try{if(!origin.maintenance)origin.library.saveViewport(desktopNavigation,key,anchor,position,top);}catch(Exception ignored){}});
    }
    @Override void lock(){finishSelection();super.lock();}
    @Override void onCovered(){personalContext++;collectionTitleRevision++;undo.clear();}
    @Override protected void onPause(){undo.clear();if(adapter!=null)adapter.suspend();finishSelection();rememberViewport();if(preferences!=null)savePreferences();super.onPause();}
    private void finishRefresh(){refreshInFlight=false;if(refreshAgain&&!isFinishing()&&!isDestroyed()){refreshAgain=false;handler.post(updateSearch);}}
    void refresh(){
        if(state==null||state.maintenance||!state.unlocked||search==null)return;
        if(sponsored!=null)sponsored.bind(state,channelsMode||downloads?0:channelId);
        if(channelsMode){selectionViewport=null;renderChannels();return;}
        if(refreshInFlight){refreshAgain=true;return;}refreshInFlight=true;
        final State origin=state;final int current=++revision;final MediaFilter f=currentFilter();final String key=f.key();
        // Save the displayed filter before a search, sort, or chat change replaces its adapter.
        if (!key.equals(filterKey) && (!restoreViewport || !filterKey.equals(viewportKey))) rememberViewport();
        if(selectionViewport!=null&&!key.equals(selectionViewport.key))selectionViewport=null;
        final SelectionViewport transition=selectionViewport;
        final boolean preserve=adapter!=null&&key.equals(filterKey),remembered=transition==null&&restoreViewport&&key.equals(viewportKey);
        final int anchorIndex=transition!=null?transition.position:remembered?viewportPosition:preserve?grid.getFirstVisiblePosition():0;
        final int anchorTop=transition!=null?transition.top:remembered?viewportTop:preserve&&grid.getChildCount()>0?grid.getChildAt(0).getTop():0;
        final Item anchor=transition!=null?transition.item:remembered?viewportAnchor:preserve?adapter.item(anchorIndex):null;
        final boolean needsStored=transition==null&&!remembered&&!preserve;
        origin.database.execute(()->{try{
            if(origin.maintenance)throw new IllegalStateException();final DateSections months=origin.library.dateSections(f);int count=f.sort<=1?months.total:origin.library.count(f);final int ranked=anchor==null?-1:origin.library.position(anchor,f,transition!=null&&f.stacked);final Library.Viewport stored=needsStored?origin.library.viewport(desktopNavigation,f):null;
            runOnUiThread(()->{if(state!=origin||current!=revision)return;finishRefresh();if(isFinishing()||isDestroyed()||!state.unlocked||!UiSource.available(this)||channelsMode||!key.equals(currentFilter().key()))return;
                if(transition!=selectionViewport){refresh();return;}
                selectionViewport=null;
                boolean anchored=transition!=null||preserve||remembered;
                int position=anchored?(ranked>=0?ranked:anchorIndex):stored==null?0:stored.position,top=anchored?anchorTop:stored==null?0:stored.top;
                if(transition==null&&preserve&&!remembered&&grid.getFirstVisiblePosition()!=anchorIndex){position=grid.getFirstVisiblePosition();top=grid.getChildCount()>0?grid.getChildAt(0).getTop():0;}
                if(transition!=null&&top>0&&grid.getChildCount()>0){
                    // Restore the first visible row even when the pressed tile was farther down.
                    int columns=Math.max(1,grid.getNumColumns());
                    int rowHeight=Math.max(1,grid.getChildAt(0).getHeight()+grid.getVerticalSpacing());
                    int rows=Math.min(position/columns,(top-1)/rowHeight+1);
                    position-=rows*columns;
                    top=Math.min(0,top-rows*rowHeight);
                }
                if(preserve){adapter.sections(months);adapter.refreshCount(count);}else{if(adapter!=null)adapter.close();adapter=new PagedAdapter(this,origin,f,count);adapter.sections(months);adapter.selection(selected);grid.setAdapter(adapter);}filterKey=key;grid.setDateNavigationEnabled(f.sort<=1&&count>0);
                channelView.setVisibility(View.GONE);grid.setVisibility(count>0?View.VISIBLE:View.GONE);emptyPanel.setVisibility(count > 0 ? View.GONE : View.VISIBLE);if(count>0)GalleryUi.restoreGrid(grid,Math.min(position,count-1),top);
                // Keep an explicit return anchor until layout applies it; a faster refresh otherwise captures the old row.
                if(remembered&&count>0){final Item expected=viewportAnchor;final int expectedPosition=viewportPosition;grid.getViewTreeObserver().addOnPreDrawListener(new android.view.ViewTreeObserver.OnPreDrawListener(){public boolean onPreDraw(){if(viewportAnchor==expected&&viewportPosition==expectedPosition&&viewportKey.equals(key)&&grid.getCount()>expectedPosition&&(grid.getFirstVisiblePosition()>expectedPosition||grid.getLastVisiblePosition()<expectedPosition))return true;if(grid.getViewTreeObserver().isAlive())grid.getViewTreeObserver().removeOnPreDrawListener(this);if(viewportAnchor==expected&&viewportPosition==expectedPosition&&viewportKey.equals(key))restoreViewport=false;return true;}});}else restoreViewport=false;
                boolean restricted=!f.query.trim().isEmpty()||f.active()>(downloads?1:0);
                empty.setText(count == 0 ? (restricted ? getString(R.string.lib_empty_filtered)
                        : f.availability == 1 ? getString(R.string.lib_empty_downloads)
                        : UiSource.isLocal(this) ? getString(R.string.lib_empty_imported) : getString(R.string.lib_empty_library)) : "");
                emptyAction.setVisibility(count == 0 ? View.VISIBLE : View.GONE);
                if (restricted) {
                    emptyAction.setText(getString(R.string.lib_review_filters));
                    emptyAction.setOnClickListener(view -> showFilters());
                } else if (f.availability == 1) {
                    emptyAction.setText(getString(R.string.lib_view_downloads));
                    emptyAction.setOnClickListener(view -> navigate(GalleryWorkspace.DOWNLOADS));
                } else if (UiSource.isLocal(this)) {
                    emptyAction.setText(getString(R.string.lib_import_files));
                    emptyAction.setOnClickListener(view -> navigate("import"));
                } else {
                    emptyAction.setText(getString(R.string.lib_open_sources));
                    emptyAction.setOnClickListener(view -> navigate(GalleryWorkspace.SOURCES));
                }
                updateSyncControl();
                if (!SyncService.running(state.key)) {
                    String summary = SyncService.stopped(state.key)
                            ? getResources().getQuantityString(f.availability == 1 ? R.plurals.lib_saved_file_count
                                    : R.plurals.lib_file_count, count, count)
                            : SyncService.message(this, state.key);
                    status.setText(summary);
                    status.setContentDescription(summary);
                }
            });
        }catch(Exception error){runOnUiThread(()->{if(state!=origin||current!=revision)return;finishRefresh();if(!channelsMode&&!isDestroyed()&&key.equals(currentFilter().key()))status.setText(getString(R.string.lib_search_error));});}});
    }
    private void open(Item item){rememberViewport();if(adapter!=null)adapter.suspend();MediaFilter visible=adapter==null?currentFilter():adapter.snapshot();startActivityForResult(sourceIntent(visible.stacked&&item.stackCount>1?StackActivity.class:ViewerActivity.class).putExtra("channel",item.channel).putExtra("id",item.id).putExtra("revision",item.revision).putExtra("viewer-filter",visible.bundle()),74);}
    private boolean personalCurrent(State origin,long expected,int context){return state==origin&&context==personalContext&&state.unlocked&&!isFinishing()&&!isDestroyed()&&biometricCurrent(expected);}
    private void actions(Item item){
        final State origin=state;final long expected=unlockEpoch();final int context=personalContext;origin.database.execute(()->{boolean saved=origin.library.offline(item);Library.Flags marks=origin.library.flags(item);runOnUiThread(()->{if(!personalCurrent(origin,expected,context))return;
            List<String> labels = new ArrayList<>(java.util.Arrays.asList(
                    getString(R.string.lib_open),
                    getString(saved ? R.string.lib_remove_download : R.string.lib_save_offline),
                    getString(UiSource.isTato(this) ? R.string.lib_find_similar : R.string.lib_visual_info),
                    getString(R.string.lib_enable_duplicate_filter),
                    getString(marks.favorite ? R.string.lib_remove_favorites : R.string.lib_add_favorites),
                    getString(marks.later ? R.string.lib_remove_watch_later : R.string.lib_watch_later),
                    getString(R.string.lib_albums), getString(R.string.lib_tags)));
            if (BuildConfig.LITE_EDITION) labels.remove(2);
            new SecureDialogs.Builder(this).setTitle(item.label(this)).setItems(labels.toArray(new String[0]),(dialog,index)->{
            int choice = BuildConfig.LITE_EDITION && index >= 2 ? index + 1 : index;
            if(choice==6||choice==7){PersonalUi.memberships(this,origin,Collections.singletonList(item),choice==6?0:1,this::refresh);}else if(choice==4||choice==5){origin.database.execute(()->{try{PersonalLibrary.Change change=origin.library.personal.change(Collections.singletonList(item),choice==4?(marks.favorite?"unfavorite":"favorite"):(marks.later?"unlater":"later"));runOnUiThread(()->{if(personalCurrent(origin,expected,context)){undo.show(origin,change,getString(R.string.lib_mark_saved),expanded?16:72,this::refresh);refresh();}});}catch(Exception failed){runOnUiThread(()->Toast.makeText(this,getString(R.string.lib_save_mark_error),Toast.LENGTH_SHORT).show());}});}else if(choice==0)open(item);else if(choice==2)startActivity(sourceIntent(VisualActivity.class).putExtra("channel",item.channel).putExtra("id",item.id));else if(choice==3){duplicates=true;savePreferences();updateFilterLabel();refresh();}else if(saved){new SecureDialogs.Builder(this).setTitle(getString(R.string.lib_remove_download_question)).setMessage(getString(R.string.lib_remove_download_info)).setNegativeButton(getString(R.string.lib_keep),null).setPositiveButton(getString(R.string.lib_remove),(d,w)->origin.database.execute(()->{try{origin.media.removeDownload(item);origin.library.offline(item,false);runOnUiThread(this::refresh);}catch(Exception error){runOnUiThread(()->Toast.makeText(this,getString(R.string.lib_remove_download_error),Toast.LENGTH_SHORT).show());}})).show();}else DownloadService.start(this,origin.key,item);
        }).show();});});
    }
    private void storage(){startActivity(sourceIntent(StorageActivity.class));}
    private void help(){String connection=UiSource.isLocal(this)?getString(R.string.lib_privacy_local):!UiSource.isTato(this)?getString(R.string.lib_privacy_telegram):getString(R.string.lib_privacy_tato);
        new SecureDialogs.Builder(this).setTitle(getString(R.string.lib_privacy_title)).setMessage(getString(R.string.lib_privacy_info, connection)).setPositiveButton(getString(R.string.lib_got_it),null).show();}
    @Override protected void onSaveInstanceState(Bundle out) {
        rememberViewport();
        super.onSaveInstanceState(out);
        out.putString("authorization-source", authorizationSource);
        if (workspace != null && (workspace.is(GalleryWorkspace.SOURCES) || workspace.is(GalleryWorkspace.SAVED))) {
            out.putString(GalleryWorkspace.SECTION, workspace.is(GalleryWorkspace.SAVED) ? GalleryWorkspace.SAVED : GalleryWorkspace.SOURCES);
        }
        out.putBoolean("downloads", downloads);
        out.putBoolean("channels", channelsMode);
    }

    @Override boolean hasWorkspaceBack() {
        return workspace != null && (!workspace.is(GalleryWorkspace.LIBRARY) || channelsMode || UiSource.hasPrevious(this));
    }

    @Override boolean handleWorkspaceBack() {
        if (!GalleryWorkspace.usable(this)) return false;
        if (downloads && workspace.is(GalleryWorkspace.DOWNLOADS) && !workspace.showingOverlay()) {
            navigate(GalleryWorkspace.LIBRARY);
            navigate(GalleryWorkspace.DOWNLOADS);
            return true;
        }
        if (!workspace.is(GalleryWorkspace.LIBRARY) || channelsMode) {
            navigate(GalleryWorkspace.LIBRARY);
            return true;
        }
        return UiSource.back(this, this::sourceChanged);
    }

    @Override public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        if (workspace == null) return;
        rememberViewport();
        expanded = GalleryWorkspace.usesRail(configuration);
        workspace.resize();
        if (!workspace.showingOverlay()) grid.post(this::refresh);
    }
    @Override protected void onDestroy(){revision++;handler.removeCallbacksAndMessages(null);if(sponsored!=null)sponsored.close();if(adapter!=null)adapter.close();super.onDestroy();}
    private LinearLayout row(){LinearLayout row=new LinearLayout(this);row.setGravity(Gravity.CENTER_VERTICAL);return row;}
    private Button button(String label){return GalleryUi.button(this,label,false);}
    private int color(int resource){return getColor(resource);}
    private android.graphics.drawable.Drawable icon(int resource){android.graphics.drawable.Drawable d=getDrawable(resource).mutate();d.setTint(MUTED);d.setBounds(0,0,dp(20),dp(20));return d;}
}
