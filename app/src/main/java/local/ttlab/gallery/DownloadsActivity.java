package local.ttlab.gallery;

import android.app.AlertDialog;
import android.content.*;
import android.content.res.ColorStateList;
import android.database.Cursor;
import android.os.*;
import android.view.*;
import android.widget.*;
import java.util.*;
import java.util.concurrent.*;

/** Read-only, bounded queue snapshots; transfers remain in the existing encrypted foreground service. */
public final class DownloadsActivity extends SecureActivity {
    private static final int PAGE=48;
    private final Handler ui=new Handler(Looper.getMainLooper());
    private final ExecutorService reader=Executors.newSingleThreadExecutor();
    private TextView summary,notice,pageLabel;private ListView list;private Button all,previous,next;
    private Rows adapter;private Button saved;private boolean resumed,listening,loading,scrolling;private int page;private long epoch;
    private final Runnable poll=()->refresh();
    private final BroadcastReceiver changed=new BroadcastReceiver(){@Override public void onReceive(Context c,Intent i){if(state==null||!state.key.equals(i.getStringExtra("source")))return;ui.removeCallbacks(poll);ui.post(poll);}};
    @Override protected void onCreate(Bundle state){
        super.onCreate(state);if(this.state==null)return;if(state!=null)page=Math.max(0,state.getInt("downloads-page",0));
        LinearLayout root = GalleryWorkspace.page(this);
        LinearLayout top = GalleryWorkspace.toolbar(this, getString(R.string.view_downloads), null, null);
        ImageButton more = GalleryUi.icon(this, R.drawable.ic_gallery_more, getString(R.string.view_download_options));
        more.setOnClickListener(view -> showOptions());
        top.addView(more);
        root.addView(top);
        GalleryWorkspace.sectionLabel(this, root, UiSource.label(this, this.state.key));
        summary=text(getString(R.string.view_loading_downloads),14,color(R.color.gallery_muted));summary.setPadding(dp(20),dp(8),dp(20),dp(8));root.addView(summary);
        LinearLayout commands=new LinearLayout(this);commands.setGravity(Gravity.CENTER_VERTICAL);commands.setPadding(dp(16),0,dp(16),dp(8));
        all=GalleryUi.button(this,getString(R.string.view_resume_all),false);all.setEnabled(false);commands.addView(all,new LinearLayout.LayoutParams(0,-2,1));
        saved=GalleryUi.button(this,getString(R.string.view_saved_files),false);saved.setOnClickListener(view -> navigate(GalleryWorkspace.DOWNLOAD_FILES));LinearLayout.LayoutParams savedLayout=new LinearLayout.LayoutParams(0,-2,1);savedLayout.leftMargin=dp(8);commands.addView(saved,savedLayout);root.addView(commands);
        notice=text(getString(R.string.view_downloads_notice),12,color(R.color.gallery_muted));notice.setPadding(dp(20),0,dp(20),dp(12));root.addView(notice);
        list=new ListView(this);list.setDividerHeight(0);list.setClipToPadding(false);list.setPadding(dp(16),0,dp(16),dp(8));adapter=new Rows();list.setAdapter(adapter);list.setOnScrollListener(new AbsListView.OnScrollListener(){public void onScrollStateChanged(AbsListView v,int state){scrolling=state!=SCROLL_STATE_IDLE;}public void onScroll(AbsListView v,int first,int visible,int total){}});root.addView(list,new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout pages=new LinearLayout(this);pages.setPadding(dp(16),dp(4),dp(16),dp(12));pages.setGravity(Gravity.CENTER_VERTICAL);
        previous=GalleryUi.button(this,getString(R.string.view_previous_page),false);previous.setOnClickListener(v->{if(page>0){page--;list.setSelection(0);refresh();}});pages.addView(previous);
        pageLabel=text("",12,color(R.color.gallery_muted));pageLabel.setGravity(Gravity.CENTER);pages.addView(pageLabel,new LinearLayout.LayoutParams(0,-2,1));
        next=GalleryUi.button(this,getString(R.string.view_next_page),false);next.setOnClickListener(v->{page++;list.setSelection(0);refresh();});pages.addView(next);root.addView(pages);
        GalleryWorkspace workspace = new GalleryWorkspace(this, root, this::navigate);
        workspace.show(GalleryWorkspace.DOWNLOADS, null);
        content(workspace.view());
    }
    private void navigate(String section) {
        if (!GalleryWorkspace.usable(this) || GalleryWorkspace.DOWNLOADS.equals(section)) return;
        if (getIntent().hasExtra(GalleryWorkspace.SECTION)) {
            setResult(RESULT_OK, new Intent().putExtra(GalleryWorkspace.SECTION, section));
        } else UiSource.open(this, state.key, section);
        finish();
    }

    private int color(int id){return getColor(id);}
    @Override protected void onResume(){super.onResume();resumed=true;if(state!=null&&state.unlocked)refresh();}
    @Override void onUnlocked(){refresh();}
    @Override protected void onStart(){super.onStart();IntentFilter f=new IntentFilter(DownloadService.CHANGED);registerReceiver(changed,f,"local.ttlab.permission.GALLERY",null,Build.VERSION.SDK_INT>=33?Context.RECEIVER_NOT_EXPORTED:0);listening=true;}
    @Override protected void onStop(){if(listening){unregisterReceiver(changed);listening=false;}super.onStop();}
    @Override protected void onPause(){resumed=false;epoch++;ui.removeCallbacksAndMessages(null);super.onPause();}
    private void refresh(){
        if(!resumed||state==null||!state.unlocked||isFinishing()||isDestroyed())return;
        saved.setEnabled(true);
        if(loading){ui.removeCallbacks(poll);ui.postDelayed(poll,500);return;}loading=true;final long request=++epoch;final int requestedPage=page;
        reader.execute(()->{
            try{
                Snapshot snapshot=new Snapshot();
                try(Cursor c=state.library.db.rawQuery("SELECT count(*),COALESCE(sum(CASE WHEN status IN('queued','running') THEN 1 ELSE 0 END),0),COALESCE(sum(progress),0) FROM downloads",(String[])null)){c.moveToFirst();snapshot.total=c.getInt(0);snapshot.active=c.getInt(1);snapshot.bytes=c.getLong(2);}
                snapshot.saved=state.library.count(0,"",0,true);
                int safePage=Math.max(0,Math.min(requestedPage,Math.max(0,(snapshot.total-1)/PAGE)));snapshot.page=safePage;
                try(Cursor c=state.library.db.rawQuery("SELECT d.channel,d.id,d.progress,d.status,d.error,m.name,m.size FROM downloads d LEFT JOIN media m ON m.channel=d.channel AND m.id=d.id ORDER BY CASE d.status WHEN 'running' THEN 0 WHEN 'queued' THEN 1 WHEN 'error' THEN 2 ELSE 3 END,d.priority DESC,d.added,d.channel,d.id LIMIT ? OFFSET ?",new String[]{""+PAGE,""+(safePage*PAGE)})){
                    while(c.moveToNext())snapshot.rows.add(new Row(c.getInt(0),c.getInt(1),c.getLong(2),c.getString(3),c.getString(4),c.isNull(5)?getString(R.string.view_outside_catalogue):c.getString(5),c.isNull(6)?0:c.getLong(6)));
                }
                ui.post(()->{loading=false;if(!resumed||request!=epoch||!state.unlocked||isDestroyed())return;render(snapshot);ui.removeCallbacks(poll);ui.postDelayed(poll,1000);});
            }catch(Exception failure){ui.post(()->{loading=false;if(!resumed||request!=epoch||isDestroyed())return;summary.setText(getString(R.string.view_queue_read_failed));});}
        });
    }
    private void render(Snapshot snapshot){
        page=snapshot.page;
        String savedCount=getResources().getQuantityString(R.plurals.view_saved_count,snapshot.saved,snapshot.saved);
        if(snapshot.total==0)summary.setText(getString(R.string.view_downloads_summary_empty, savedCount));
        else{
            String pending=getResources().getQuantityString(R.plurals.view_pending_count,snapshot.total,snapshot.total);
            summary.setText(getString(R.string.view_downloads_summary, pending,savedCount,DownloadProgress.bytes(this,snapshot.bytes)));
        }
        boolean live=DownloadService.running(state.key)&&snapshot.active>0;all.setText(live?getString(R.string.view_pause_all):getString(R.string.view_resume_all));all.setEnabled(snapshot.total>0);all.setOnClickListener(v->control(live?"pause-all":"resume-all",0,0));
        int first=list.getFirstVisiblePosition(),offset=list.getChildCount()>0?list.getChildAt(0).getTop():0;adapter.rows=snapshot.rows;adapter.notifyDataSetChanged();if(!scrolling&&!adapter.rows.isEmpty())list.setSelectionFromTop(Math.min(first,adapter.rows.size()-1),offset);
        previous.setEnabled(page>0);next.setEnabled((page+1)*PAGE<snapshot.total);pageLabel.setText(snapshot.total==0?getString(R.string.view_no_queue):getString(R.string.view_queue_position, page+1,(snapshot.total+PAGE-1)/PAGE));
        notice.setText(snapshot.total==0?getString(R.string.view_downloads_empty):live?getString(R.string.view_downloads_active):getString(R.string.view_downloads_stopped));
    }
    private void showOptions(){
        String[] options=adapter.getCount()>0?new String[]{getString(R.string.view_storage),getString(R.string.view_cancel_download_queue)}:new String[]{getString(R.string.view_storage)};
        GalleryUi.menu(this,getString(R.string.view_downloads),options,n->{
            if(n==0){startActivity(sourceIntent(StorageActivity.class));return;}
            android.app.AlertDialog confirm=new SecureDialogs.Builder(this).setTitle(getString(R.string.view_confirm_cancel_queue))
                .setMessage(getString(R.string.view_confirm_cancel_queue_message, UiSource.label(this, state.key)))
                .setNegativeButton(getString(R.string.view_keep),null).setPositiveButton(getString(R.string.view_cancel_queue),(d,w)->control("cancel",0,0)).create();
            trackPrivateDialog(confirm);confirm.show();
        });
    }
    private void control(String action,int channel,int id){
        if(!state.unlocked)return;
        try{if(!DownloadService.control(this,state.key,action,channel,id)){notice.setText(getString(R.string.view_download_platform_denied));return;}notice.setText(action.startsWith("pause")?getString(R.string.view_pause_requested):getString(R.string.view_download_requested));ui.removeCallbacks(poll);ui.postDelayed(poll,250);}
        catch(RuntimeException blocked){notice.setText(getString(R.string.view_download_platform_denied));}
    }
    private final class Rows extends BaseAdapter {
        List<Row> rows=Collections.emptyList();
        @Override public int getCount(){return rows.size();}@Override public Object getItem(int p){return rows.get(p);}@Override public long getItemId(int p){return p<0||p>=rows.size()?AdapterView.INVALID_ROW_ID:((long)rows.get(p).channel<<32)^(rows.get(p).id&0xffffffffL);}
        @Override public View getView(int position,View recycled,ViewGroup parent){
            Row row=rows.get(position);LinearLayout view=recycled instanceof LinearLayout?(LinearLayout)recycled:new LinearLayout(DownloadsActivity.this);view.removeAllViews();view.setOrientation(LinearLayout.VERTICAL);view.setPadding(dp(4),dp(14),dp(4),dp(14));
            view.setContentDescription(row.name);
            TextView name=text(row.name.isEmpty()?getString(R.string.view_unnamed_file):row.name,16,color(R.color.gallery_foreground));name.setMaxLines(2);name.setEllipsize(android.text.TextUtils.TruncateAt.END);view.addView(name);
            boolean current="running".equals(row.status)&&DownloadService.running(state.key);String label=current?getString(R.string.view_downloading):"paused".equals(row.status)?getString(R.string.view_download_paused):"error".equals(row.status)?getString(R.string.view_download_stopped):"running".equals(row.status)?getString(R.string.view_download_interrupted):getString(R.string.view_download_queued);
            int percent=DownloadProgress.percent(row.bytes,row.total);TextView status=text(getString(R.string.view_download_percent, label,percent),13,color(R.color.gallery_muted));status.setPadding(0,dp(5),0,dp(5));view.addView(status);
            ProgressBar progress=new ProgressBar(DownloadsActivity.this,null,android.R.attr.progressBarStyleHorizontal);progress.setMax(100);progress.setProgress(percent);progress.setProgressTintList(ColorStateList.valueOf(color(R.color.gallery_primary)));progress.setProgressBackgroundTintList(ColorStateList.valueOf(color(R.color.gallery_outline)));progress.setContentDescription(getString(R.string.view_download_percent_a11y, percent));view.addView(progress,new LinearLayout.LayoutParams(-1,dp(6)));
            String detail=getString(R.string.view_download_size, DownloadProgress.bytes(DownloadsActivity.this,row.bytes),DownloadProgress.bytes(DownloadsActivity.this,row.total));DownloadService.Transfer active=DownloadService.transfer(state.key);
            if(current&&active!=null&&active.channel==row.channel&&active.id==row.id){long elapsed=SystemClock.elapsedRealtime()-active.startElapsed;long speed=elapsed>0?(long)((active.bytes-active.startBytes)*1000d/elapsed):0;detail=getString(R.string.view_download_transfer, detail,DownloadProgress.bytes(DownloadsActivity.this,speed),DownloadProgress.remainingLabel(DownloadsActivity.this,active.remainingSeconds()));}
            TextView bytes=text(detail,12,color(R.color.gallery_muted));bytes.setPadding(0,dp(7),0,dp(4));view.addView(bytes);
            if("error".equals(row.status)&&row.error!=null&&!row.error.isEmpty()){TextView error=text(DownloadService.errorLabel(DownloadsActivity.this,row.error,state.key),13,color(R.color.gallery_error));error.setPadding(0,dp(4),0,dp(4));view.addView(error);}
            LinearLayout controls=new LinearLayout(DownloadsActivity.this);boolean pausable=("running".equals(row.status)||"queued".equals(row.status))&&DownloadService.running(state.key);
            Button toggle=GalleryUi.button(DownloadsActivity.this,pausable?getString(R.string.view_pause):"error".equals(row.status)?getString(R.string.view_retry):getString(R.string.view_resume),false);toggle.setOnClickListener(v->control(pausable?"pause":"resume",row.channel,row.id));controls.addView(toggle,new LinearLayout.LayoutParams(0,-2,1));
            ImageButton options=GalleryUi.icon(DownloadsActivity.this,R.drawable.ic_gallery_more,getString(R.string.view_download_file_options, name.getText()));options.setTag("queue-options-"+row.channel+"-"+row.id);options.setOnClickListener(v->{boolean inFlight="running".equals(row.status)&&DownloadService.running(state.key);String[] actions=inFlight?new String[]{getString(R.string.view_cancel_download)}:new String[]{getString(R.string.view_download_first),getString(R.string.view_cancel_download)};GalleryUi.menu(DownloadsActivity.this,getString(R.string.view_download),actions,n->{if(!inFlight&&n==0)control("priority",row.channel,row.id);else new SecureDialogs.Builder(DownloadsActivity.this).setTitle(getString(R.string.view_confirm_cancel_download)).setMessage(getString(R.string.view_cancel_download_message)).setNegativeButton(getString(R.string.view_keep),null).setPositiveButton(getString(R.string.view_cancel_download),(d,w)->control("remove",row.channel,row.id)).show();});});controls.addView(options,new LinearLayout.LayoutParams(dp(48),dp(48)));view.addView(controls);return view;
        }
    }
    @Override protected void onSaveInstanceState(Bundle out){out.putInt("downloads-page",page);super.onSaveInstanceState(out);}
    @Override protected void onDestroy(){epoch++;ui.removeCallbacksAndMessages(null);reader.shutdownNow();super.onDestroy();}
    private static final class Snapshot {int total,active,saved,page;long bytes;final List<Row> rows=new ArrayList<>();}
    private static final class Row {final int channel,id;final long bytes,total;final String status,error,name;Row(int channel,int id,long bytes,String status,String error,String name,long total){this.channel=channel;this.id=id;this.bytes=bytes;this.status=status;this.error=error;this.name=name;this.total=total;}}
}
