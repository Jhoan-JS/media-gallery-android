package local.ttlab.gallery;
import android.content.Context;
import java.util.concurrent.*;
final class State {
    private static State instance,telegram,local,web,gelbooru;private static boolean restoresChecked;
    final String key,liveId;final android.content.SharedPreferences preferences;
    private static final State[] liveGelbooru = new State[2];
    private static final ExecutorService webSessions = Executors.newSingleThreadExecutor(r ->
            new Thread(r,"gallery-web-sessions"));
    final WebCatalogue webCatalogue;
    final Library library;final Vault vault,securityVault;final Source source;final MediaCache media;final VisualIndex visual;
    final ThreadPoolExecutor gridPreviews=new ThreadPoolExecutor(2,2,10,TimeUnit.SECONDS,new ArrayBlockingQueue<Runnable>(128),r->{Thread t=new Thread(r,"gallery-grid-preview");t.setPriority(Thread.MIN_PRIORITY);return t;});
    final ExecutorService database=Executors.newSingleThreadExecutor();
    final ThreadPoolExecutor thumbnails=new ThreadPoolExecutor(3,3,10,TimeUnit.SECONDS,new ArrayBlockingQueue<Runnable>(48),new ThreadPoolExecutor.DiscardOldestPolicy());
    static volatile boolean unlocked,maintenance;static volatile long paused;
    private State(Context c)throws Exception{this(c,"tato");}
    private State(Context c,String sourceKey)throws Exception{this(c,sourceKey,null);}
    private State(Context c,String sourceKey,State saved)throws Exception{
        gridPreviews.allowCoreThreadTimeOut(true);key=SourceId.require(sourceKey);
        liveId=saved==null?null:java.util.UUID.randomUUID().toString();
        synchronized(State.class){if(!restoresChecked){GalleryBackup.finishRestore(c);restoresChecked=true;}}
        securityVault=saved!=null?saved.securityVault:new Vault(c);
        vault=saved!=null?saved.vault:"tato".equals(key)?securityVault:new Vault(c,SourceId.vault(key));
        preferences=saved!=null?saved.preferences:PrivatePreferences.open(c,key,vault);
        byte[] databaseKey=liveId==null?vault.databaseKey():new byte[0];
        try{library=new Library(liveId==null?c.getDatabasePath(SourceId.database(key)):null,databaseKey);}
        finally{java.util.Arrays.fill(databaseKey,(byte)0);}
        webCatalogue=SourceId.web(key)?new WebCatalogue(library):null;
        if(SourceId.web(key))source=new WebSource(c,vault,saved==null?library:saved.library,key,liveId,saved==null?null:(WebSource)saved.source);
        else if(SourceId.local(key))source=new Source(c,vault,library,"","local.ttlab.no-connector",false,"Archivos propios"){
            @Override void guard()throws java.io.IOException{throw new java.io.FileNotFoundException("La copia local no está disponible");}
            @Override synchronized int rangeSize(){return CHUNK;}
        };
        else source="tato".equals(key)?new Source(c,vault,library):new TelegramSource(c,vault,library);
        visual=!BuildConfig.LITE_EDITION&&"tato".equals(key)?new VisualIndex(c,library,vault):null;
        media=new MediaCache(c,vault,source,library,liveId!=null);media.visual=visual;
        if(SourceId.local(key)){LocalFiles.prepare(this);database.execute(()->{try{LocalFiles.cleanup(this);}catch(Exception pending){/* Keep the journal to retry on the next import. */}});}
    }
    private static int webScreen(Context context) { return DesktopSharing.isDesktop(context) ? 1 : 0; }

    static State startWebLive(Context context, State saved)throws Exception {
        if (!WebSource.GELBOORU.equals(saved.key)) throw new IllegalArgumentException();
        int screen = webScreen(context);
        State next = new State(context.getApplicationContext(),saved.key,saved);
        Future<?> opening;
        synchronized (State.class) {
            if (!unlocked || (screen == 1 && !DesktopSharing.allowed((SecureActivity)context))) {
                endWebLive(next);
                throw new SecurityException("La sesión de Gelbooru terminó");
            }
            endWebLive(liveGelbooru[screen]);
            liveGelbooru[screen] = next;
            // The single queue closes older sessions before allocating their replacement.
            opening = webSessions.submit(() -> { ((WebSource)next.source).beginLive(); return null; });
        }
        try {
            opening.get();
        } catch (ExecutionException unavailable) {
            endWebLive(next);
            Throwable cause = unavailable.getCause();
            if (cause instanceof Exception) throw (Exception) cause;
            throw unavailable;
        } catch (InterruptedException interrupted) {
            endWebLive(next);
            Thread.currentThread().interrupt();
            throw interrupted;
        }
        synchronized (State.class) {
            if (liveGelbooru[screen] != next) throw new java.io.IOException("La sesión de Gelbooru terminó");
            return next;
        }
    }

    static synchronized State resolve(Context context,String key,String live)throws Exception {
        StrictVault.requireAccess();
        if (live == null) return get(context,key);
        State session = liveGelbooru[webScreen(context)];
        if (session == null || !session.key.equals(key) || !session.liveId.equals(live))
            throw new java.io.IOException("La sesión de Gelbooru terminó");
        return session;
    }

    static synchronized void endDesktopWebLive() { endWebLive(liveGelbooru[1]); }

    static synchronized void endWebLiveSessions() {
        for (State session : liveGelbooru) endWebLive(session);
    }

    static synchronized void endWebLive(State session) {
        if (session == null || session.liveId == null || session.database.isShutdown()) return;
        for (int screen = 0; screen < liveGelbooru.length; screen++)
            if (liveGelbooru[screen] == session) liveGelbooru[screen] = null;
        session.gridPreviews.shutdownNow();
        session.thumbnails.shutdownNow();
        session.media.clearMemory();
        webSessions.execute(() -> ((WebSource)session.source).endLive());
        session.database.execute(() -> {
            session.media.clearMemory();
            session.library.db.close();
        });
        session.database.shutdown();
    }
    static synchronized State get(Context c)throws Exception{return get(c,UiSource.key(c));}
    static synchronized State get(Context c,String key)throws Exception{
        StrictVault.requireAccess();
        SourceId.require(key);if("tato".equals(key)){if(instance==null)instance=new State(c.getApplicationContext(),key);return instance;}
        if(SourceId.local(key)){if(local==null)local=new State(c.getApplicationContext(),key);return local;}
        if(WebSource.GELBOORU.equals(key)){if(gelbooru==null)gelbooru=new State(c.getApplicationContext(),key);return gelbooru;}
        if(SourceId.web(key)){if(web==null)web=new State(c.getApplicationContext(),key);return web;}
        if(telegram==null)telegram=new State(c.getApplicationContext(),key);return telegram;
    }
}
