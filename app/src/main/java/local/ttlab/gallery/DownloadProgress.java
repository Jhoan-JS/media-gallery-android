package local.ttlab.gallery;

import android.content.Context;
import java.util.Locale;

final class DownloadProgress {
    static int percent(long bytes,long total){return total<=0?0:(int)Math.min(100,Math.max(0,bytes)*100d/total);}
    static long resumeBytes(long bytes,long total){return total<=0?0:bytes>=total?total:Math.max(0,bytes)/131072*131072;}
    static long remainingSeconds(long bytes,long total,long startBytes,long elapsedMs){
        if(total>0&&bytes>=total)return 0;
        if(total<=0||bytes<=startBytes||elapsedMs<=0)return -1;
        return (long)Math.ceil((total-bytes)*(elapsedMs/1000d)/(bytes-startBytes));
    }
    static String bytes(Context context,long bytes){
        return bytes(bytes,context.getResources().getConfiguration().getLocales().get(0));
    }
    static String bytes(long bytes,Locale locale){
        double value=Math.max(0,bytes);String[] units={"B","KiB","MiB","GiB"};int unit=0;
        while(value>=1024&&unit<units.length-1){value/=1024;unit++;}
        return unit==0?String.format(locale,"%d B",(long)value):String.format(locale,"%.1f %s",value,units[unit]);
    }
    static int remainingLabelId(long seconds){
        if(seconds<0)return R.string.view_eta_calculating;
        if(seconds<60)return R.string.view_eta_under_minute;
        return seconds<3600?R.string.view_eta_minutes:R.string.view_eta_hours;
    }
    static long etaMinutes(long seconds){
        return seconds<3600?(seconds+59)/60:(seconds%3600)/60;
    }
    static String remainingLabel(Context context,long seconds){
        int label=remainingLabelId(seconds);
        if(label==R.string.view_eta_hours)return context.getString(label,seconds/3600,etaMinutes(seconds));
        if(label==R.string.view_eta_minutes)return context.getString(label,etaMinutes(seconds));
        return context.getString(label);
    }
}
