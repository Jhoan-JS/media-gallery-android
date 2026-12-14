package local.ttlab.gallery;
import android.app.*;import android.os.Bundle;import android.content.*;
/** End the user session when the gallery has no visible activity or the screen turns off. */
public final class GalleryApplication extends Application implements Application.ActivityLifecycleCallbacks {
 private int visible;
 @Override public void onCreate(){super.onCreate();StrictVault.initialize(this);refreshNotificationChannels();registerActivityLifecycleCallbacks(this);registerReceiver(new BroadcastReceiver(){@Override public void onReceive(Context c,Intent i){lockGallery();}},new IntentFilter(Intent.ACTION_SCREEN_OFF),android.os.Build.VERSION.SDK_INT>=33?Context.RECEIVER_NOT_EXPORTED:0);}
 @Override public void onConfigurationChanged(android.content.res.Configuration configuration){
  super.onConfigurationChanged(configuration);refreshNotificationChannels();
 }
 private void refreshNotificationChannels(){SyncService.refreshChannel(this);DownloadService.refreshChannel(this);}
 @Override public void onActivityStarted(Activity a){visible++;}
 @Override public void onActivityStopped(Activity a){visible=Math.max(0,visible-1);if(visible==0&&!a.isChangingConfigurations())lockGallery();}
 private void lockGallery(){State.unlocked=false;DesktopSharing.end();StrictVault.lock();}
 public void onActivityCreated(Activity a,Bundle b){}public void onActivityResumed(Activity a){}public void onActivityPaused(Activity a){}public void onActivitySaveInstanceState(Activity a,Bundle b){}public void onActivityDestroyed(Activity a){}
}
