package local.ttlab.gallery;

import android.app.*;
import android.content.*;
import android.net.Uri;
import android.os.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.function.Function;

/** Foreground catalogue work; immutable jobs keep source-specific resume checkpoints. */
public final class SyncService extends Service {
    static final String CHANGED="local.ttlab.gallery.SYNC_CHANGED";
    static volatile boolean running;
    private static final String CHANNEL="private-catalogue";
    private static final Status IDLE=new Status(R.string.sync_idle);
    private static final String TELEGRAM_WAIT_UNTIL="telegram-history-wait-until";
    private static final Map<String,Status> messages=new ConcurrentHashMap<>();
    private static final Map<String,Integer> activeChannels=new ConcurrentHashMap<>();
    private static final Set<String> liveSources=ConcurrentHashMap.newKeySet();
    private final ExecutorService worker=Executors.newSingleThreadExecutor();
    private final Handler main=new Handler(Looper.getMainLooper());
    private final Map<String,Job> jobs=new LinkedHashMap<>();
    private volatile boolean closed;private volatile Job current;private int lastStart;
    private long nextTelegramPage;
    static int currentChannel(String source){return activeChannels.getOrDefault(SourceId.require(source),0);}
    static boolean running(String source){return liveSources.contains(SourceId.require(source));}
    private static Status message(String source){return messages.getOrDefault(SourceId.require(source),IDLE);}
    static String message(Context context,String source){return message(source).format.apply(context);}
    static boolean stopped(String source){
        int message=message(source).id;
        return message==R.string.sync_idle||message==R.string.sync_complete;
    }
    static boolean showChatMessage(String source){
        int message=message(source).id;
        return message!=R.string.sync_idle&&message!=R.string.sync_complete&&message!=R.plurals.sync_progress;
    }
    private static String selected(Context c){return c instanceof SecureActivity&&((SecureActivity)c).state!=null?((SecureActivity)c).state.key:UiSource.key(c);}
    static void start(Context c,int channel){start(c,selected(c),channel);}
    static void start(Context c,String source,int channel){if(!SourceId.local(source))request(c,route(new Intent(c,SyncService.class),source,"start").putExtra("channel",channel));}
    static void pause(Context c){pause(c,selected(c));}
    static void pause(Context c,String source){request(c,route(new Intent(c,SyncService.class).setAction("pause"),source,"pause"));}
    private static Intent route(Intent intent,String source,String action){String key=SourceId.require(source);return intent.putExtra("source",key).setData(Uri.parse("gallery://catalogue/"+key+"/"+action));}
    private static void status(String source,int message){messages.put(source,new Status(message));}
    private static void changed(Context c,String source){c.sendBroadcast(new Intent(CHANGED).putExtra("source",source).setPackage(c.getPackageName()),"local.ttlab.permission.GALLERY");}
    private static void request(Context c,Intent intent){if(!ForegroundWork.start(c,intent)){String key=intent.getStringExtra("source");status(key,R.string.sync_start_denied);changed(c,key);}}
    static void refreshChannel(Context context){
        context.getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL,context.getString(R.string.sync_notification_channel),NotificationManager.IMPORTANCE_LOW));
    }
    @Override public void onCreate(){super.onCreate();refreshChannel(this);}
    @Override public void onConfigurationChanged(android.content.res.Configuration configuration){
        super.onConfigurationChanged(configuration);refreshChannel(this);
        Job active=current;
        if(active!=null)getSystemService(NotificationManager.class).notify(20,notification(active.source));
    }
    private Notification notification(String source){
        PendingIntent stop=PendingIntent.getService(this,21,route(new Intent(this,SyncService.class).setAction("pause"),source,"pause"),PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT);
        PendingIntent open=PendingIntent.getActivity(this,20,route(new Intent(this,MainActivity.class),source,"open"),PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Builder(this,CHANNEL).setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentTitle(getString(R.string.sync_notification_title,getString(R.string.gallery_app_name),UiSource.label(this,source)))
                .setContentText(getString(R.string.sync_notification_body)).setVisibility(Notification.VISIBILITY_SECRET)
                .setContentIntent(open).setOngoing(true)
                .addAction(new Notification.Action.Builder(null,getString(R.string.sync_notification_pause),stop).build()).build();
    }
    @Override public int onStartCommand(Intent intent,int flags,int startId){
        lastStart=startId;final String key;
        try{key=SourceId.require(intent==null||intent.getStringExtra("source")==null?"tato":intent.getStringExtra("source"));}catch(IllegalArgumentException invalid){stopSelf(startId);return START_NOT_STICKY;}
        Job active=current;String shown=active==null?key:active.source;
        if(!ForegroundWork.promote(this,20,notification(shown))){status(key,R.string.sync_foreground_denied);changed(this,key);if(jobs.isEmpty())stopSelf(startId);return START_NOT_STICKY;}
        if(intent!=null&&"pause".equals(intent.getAction())){
            Job paused=jobs.get(key);if(paused!=null){paused.paused=true;status(key,R.string.sync_pausing);changed(this,key);}
            else{status(key,R.string.sync_paused);changed(this,key);if(jobs.isEmpty()){stopForeground(STOP_FOREGROUND_REMOVE);stopSelf(startId);}}
            return START_NOT_STICKY;
        }
        if(jobs.containsKey(key))return START_NOT_STICKY;
        Job job=new Job(key,intent==null?0:intent.getIntExtra("channel",0));jobs.put(key,job);liveSources.add(key);running=true;
        status(key,R.string.sync_queued);changed(this,key);worker.execute(()->synchronize(job));return START_NOT_STICKY;
    }
    private void synchronize(Job job){
        current=job;Status done;State state=null;int ending=4;boolean telegram="telegram".equals(job.source);
        try{
            state=State.get(this,job.source);
            if(state.maintenance||!state.unlocked){finish(job,new Status(R.string.sync_locked));return;}
            if(job.paused||closed){finish(job,new Status(R.string.sync_paused));return;}
            if(telegram){
                long remaining=state.preferences.getLong(TELEGRAM_WAIT_UNTIL,0)-System.currentTimeMillis();
                if(remaining>0){
                    long seconds=(remaining+999)/1000;
                    finish(job,new Status(0,context->context.getString(R.string.sync_checkpoint,
                            ConnectionMessage.telegramWaitMessage(context,seconds))));
                    return;
                }
            }
            state.source.guard();update(job,new Status(R.string.sync_fetch_chats),true);
            List<Source.Channel> channels=state.source.channels();
            if(channels.isEmpty()){
                if(telegram)throw new IllegalStateException("E_TELEGRAM_NOT_SELECTED");
                finish(job,new Status(R.string.sync_no_tato_channels));return;
            }
            state.library.channels(channels);update(job,new Status(R.string.sync_metadata),true);int total=0;
            for(Source.Channel channel:channels){
                if(job.selected>0&&channel.id!=job.selected)continue;
                job.channel=channel.id;activeChannels.put(job.source,channel.id);
                Library.SyncCursor cursor=state.library.beginSync(channel.id);
                update(job,new Status(cursor.incremental?R.string.sync_recent:R.string.sync_history),true);
                while(!job.paused&&!closed&&!state.maintenance){
                    if(telegram){
                        while(!job.paused&&!closed&&!state.maintenance){
                            long remaining=nextTelegramPage-SystemClock.elapsedRealtime();
                            if(remaining<=0)break;
                            Thread.sleep(Math.min(250,remaining));
                        }
                        if(job.paused||closed||state.maintenance)break;
                        nextTelegramPage=SystemClock.elapsedRealtime()+800;
                    }
                    Source.Page page=state.source.page(channel.id,cursor.cursor);
                    if(job.paused||closed||state.maintenance)break;
                    boolean complete=state.library.commitPage(channel.id,cursor,page);total+=page.items.size();
                    int reviewed=total;
                    update(job,new Status(R.plurals.sync_progress,context->context.getResources()
                            .getQuantityString(R.plurals.sync_progress,reviewed,reviewed)),false);
                    if(complete)break;
                }
                if(job.paused||closed||state.maintenance)break;
            }
            done=new Status(job.paused||closed||state.maintenance?R.string.sync_paused:R.string.sync_complete);
        }catch(Exception failure){
            ending=3;
            long wait=telegram?ConnectionMessage.telegramWaitSeconds(failure):0;
            boolean saved=wait>0&&state!=null;
            if(saved){
                state.preferences.edit().putLong(TELEGRAM_WAIT_UNTIL,System.currentTimeMillis()+wait*1000).commit();
                ending=2;
            }
            String reason=ConnectionMessage.store(failure,job.source);
            done=new Status(0,context->{
                String text=ConnectionMessage.describeStored(context,reason,job.source);
                return saved?context.getString(R.string.sync_checkpoint,text):text;
            });
        }
        if(job.paused||closed)ending=2;
        if(state!=null&&job.channel>0&&ending!=4)try{Library.ChatStatus last=state.library.chatStatuses().get(job.channel);if(last!=null&&last.state==1)state.library.syncState(job.channel,ending);}catch(Exception ignored){}
        finish(job,done);
    }
    private void update(Job job,Status message,boolean force){
        messages.put(job.source,message);long now=SystemClock.elapsedRealtime();if(!force&&now-job.lastUpdate<700)return;job.lastUpdate=now;
        main.post(()->{if(closed||jobs.get(job.source)!=job)return;getSystemService(NotificationManager.class).notify(20,notification(job.source));changed(this,job.source);});
    }
    private void finish(Job job,Status message){
        messages.put(job.source,message);main.post(()->{
            if(closed)return;if(jobs.get(job.source)==job)jobs.remove(job.source);activeChannels.remove(job.source);liveSources.remove(job.source);running=!liveSources.isEmpty();if(current==job)current=null;changed(this,job.source);
            if(jobs.isEmpty()){if(stopSelfResult(lastStart))stopForeground(STOP_FOREGROUND_REMOVE);}
            else{Job next=jobs.values().iterator().next();getSystemService(NotificationManager.class).notify(20,notification(next.source));}
        });
    }
    @Override public void onTimeout(int startId,int type){for(Job job:jobs.values())job.paused=true;stopSelf();}
    @Override public void onDestroy(){closed=true;for(Job job:jobs.values()){job.paused=true;changed(this,job.source);}jobs.clear();activeChannels.clear();liveSources.clear();running=false;worker.shutdownNow();super.onDestroy();}
    @Override public IBinder onBind(Intent intent){return null;}
    private static final class Status {
        final int id;
        final Function<Context,String> format;
        Status(int id){this(id,context->context.getString(id));}
        Status(int id,Function<Context,String> format){this.id=id;this.format=format;}
    }
    private static final class Job {
        final String source;final int selected;volatile boolean paused;volatile int channel;long lastUpdate;
        Job(String source,int selected){this.source=SourceId.require(source);this.selected=selected;}
    }
}
