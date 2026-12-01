package local.ttlab.gallery;

import android.app.AlertDialog;
import android.text.InputFilter;
import android.text.InputType;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Toast;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.Consumer;
import java.util.function.IntConsumer;

/** Private organization only; all database work stays on the source's executor. */
final class PersonalUi {
    private PersonalUi(){}

    static void groups(SecureActivity a,State s,int kind,Consumer<PersonalLibrary.Group> choose) {
        long epoch=a.unlockEpoch();
        if(!active(a,s,epoch)||!kind(kind))return;
        boolean album=kind==PersonalLibrary.ALBUM;
        background(a,s,epoch,()->s.library.personal.groups(kind),rows->{
            String[] labels=new String[rows.size()+1];
            for(int n=0;n<rows.size();n++)labels[n]=a.getString(R.string.org_group_count,rows.get(n).name,rows.get(n).count);
            labels[rows.size()]=a.getString(album?R.string.org_create_album:R.string.org_create_tag);
            menu(a,s,epoch,a.getString(R.string.org_pair,a.getString(groupTitle(kind)),UiSource.label(a,s.key)),labels,n->{
                if(n==rows.size()){groupName(a,s,epoch,kind,0,"",choose);return;}
                PersonalLibrary.Group row=rows.get(n);
                String[] actions={a.getString(album?R.string.org_use_album:R.string.org_use_tag),a.getString(R.string.org_rename),a.getString(album?R.string.org_delete_album:R.string.org_delete_tag)};
                menu(a,s,epoch,row.name,actions,action->{
                    if(action==0){if(choose!=null)choose.accept(row);}
                    else if(action==1)groupName(a,s,epoch,kind,row.id,row.name,choose);
                    else confirm(a,s,epoch,album?R.string.org_confirm_delete_album:R.string.org_confirm_delete_tag,a.getString(R.string.org_delete_group_explanation),R.string.org_delete,()->{
                        background(a,s,epoch,()->{s.library.personal.deleteGroup(kind,row.id);return true;},done->{if(choose!=null)choose.accept(null);},failure->message(a,R.string.org_delete_failed));
                    });
                });
            });
        },failure->message(a,album?R.string.org_read_albums_failed:R.string.org_read_tags_failed));
    }

    static void memberships(SecureActivity a,State s,List<Item> items,int kind,Runnable changed) {
        long epoch=a.unlockEpoch();
        if(!active(a,s,epoch)||!kind(kind))return;
        if(items==null||items.isEmpty()||items.size()>1000||items.contains(null)){Toast.makeText(a,a.getString(R.string.org_select_files,1000),Toast.LENGTH_LONG).show();return;}
        List<Item> snapshot=new ArrayList<>(items);
        Item opened=a instanceof ViewerActivity?snapshot.get(0):null;
        if(opened!=null)for(Item item:snapshot)if(!itemCurrent(a,item))return;
        background(a,s,epoch,opened,()->{
            List<PersonalLibrary.Group> rows=s.library.personal.groups(kind);
            Map<Long,Integer> counts=new HashMap<>();
            for(Item item:snapshot)for(Long id:s.library.personal.groupIds(item,kind))counts.put(id,counts.getOrDefault(id,0)+1);
            String[] labels=new String[rows.size()];boolean[] checked=new boolean[rows.size()];
            for(int n=0;n<rows.size();n++){
                int count=counts.getOrDefault(rows.get(n).id,0);
                checked[n]=count==snapshot.size();
                String name=rows.get(n).name;
                labels[n]=count>0&&count<snapshot.size()?a.getString(R.string.org_group_partial,name,count,snapshot.size()):name;
            }
            return new Memberships(rows,labels,checked);
        },data->{
            if(data.rows.isEmpty()){
                AlertDialog empty=new SecureDialogs.Builder(a).setTitle(groupTitle(kind))
                    .setMessage(kind==PersonalLibrary.ALBUM?R.string.org_albums_empty:R.string.org_tags_empty)
                    .setPositiveButton(R.string.org_close,null).create();
                show(a,empty);return;
            }
            boolean[] touched=new boolean[data.rows.size()];
            String count=a.getResources().getQuantityString(R.plurals.org_file_count,snapshot.size(),snapshot.size());
            AlertDialog dialog=new SecureDialogs.Builder(a).setTitle(a.getString(R.string.org_pair,a.getString(groupTitle(kind)),count))
                .setMultiChoiceItems(data.labels,data.checked,(d,n,value)->{if(active(a,s,epoch)&&itemCurrent(a,opened)){data.checked[n]=value;touched[n]=true;}})
                .setNegativeButton(R.string.org_cancel,null).setPositiveButton(R.string.org_save,null).create();
            dialog.setOnShowListener(d->dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{
                if(!active(a,s,epoch)||!itemCurrent(a,opened))return;
                boolean[] savedTouched=touched.clone(),savedChecked=data.checked.clone();
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
                background(a,s,epoch,opened,()->{
                    int applied=0;s.library.db.beginTransaction();
                    try {
                        for(int n=0;n<savedTouched.length;n++)if(savedTouched[n]&&!savedChecked[n])applied+=s.library.personal.setMembers(kind,data.rows.get(n).id,snapshot,false);
                        for(int n=0;n<savedTouched.length;n++)if(savedTouched[n]&&savedChecked[n])applied+=s.library.personal.setMembers(kind,data.rows.get(n).id,snapshot,true);
                        s.library.db.setTransactionSuccessful();
                    } finally {s.library.db.endTransaction();}
                    return applied;
                },applied->{dialog.dismiss();if(changed!=null)changed.run();},failure->{
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                    Toast.makeText(a,OrganizationError.message(a,failure,R.string.org_save_groups_failed),Toast.LENGTH_LONG).show();
                });
            }));
            show(a,dialog);
        },failure->message(a,R.string.org_read_groups_failed));
    }

    static void historySettings(SecureActivity a,State s,Runnable changed) {
        long epoch=a.unlockEpoch();
        if(!active(a,s,epoch))return;
        background(a,s,epoch,()->s.library.personal.historyEnabled(),enabled->{
            String[] actions={a.getString(enabled?R.string.org_pause_history:R.string.org_enable_history),a.getString(R.string.org_clear_history)};
            menu(a,s,epoch,a.getString(enabled?R.string.org_history_running:R.string.org_history_paused),actions,action->{
                if(action==0)background(a,s,epoch,()->{s.library.personal.setHistoryEnabled(!enabled);return true;},done->{if(changed!=null)changed.run();},failure->message(a,R.string.org_change_history_failed));
                else confirm(a,s,epoch,R.string.org_confirm_clear_history,a.getString(R.string.org_clear_history_explanation,UiSource.label(a,s.key)),R.string.org_clear,()->{
                    background(a,s,epoch,()->{s.library.personal.clearHistory();return true;},done->{if(changed!=null)changed.run();},failure->message(a,R.string.org_clear_history_failed));
                });
            });
        },failure->message(a,R.string.org_read_history_failed));
    }

    static void bookmarks(SecureActivity a,State s,Item item,int position,int duration,IntConsumer seek) {
        long epoch=a.unlockEpoch();
        if(!active(a,s,epoch)||item==null||!item.video()||!itemCurrent(a,item))return;
        background(a,s,epoch,item,()->s.library.personal.bookmarks(item),rows->{
            boolean canSave=duration>0&&position>=0&&position<=duration;
            String[] labels=new String[rows.size()+(canSave?1:0)];
            for(int n=0;n<rows.size();n++)labels[n]=a.getString(R.string.org_pair,time(rows.get(n).position),rows.get(n).name);
            if(canSave)labels[rows.size()]=a.getString(R.string.org_save_moment);
            if(labels.length==0){message(a,R.string.org_bookmarks_empty);return;}
            menu(a,s,epoch,item,a.getString(R.string.org_bookmarks),labels,n->{
                if(n==rows.size()){bookmarkName(a,s,epoch,item,position,duration,"");return;}
                PersonalLibrary.Bookmark row=rows.get(n);
                String[] actions={a.getString(R.string.org_jump_to_moment),a.getString(R.string.org_rename),a.getString(R.string.org_delete_bookmark)};
                menu(a,s,epoch,item,a.getString(R.string.org_pair,time(row.position),row.name),actions,action->{
                    if(action==0)background(a,s,epoch,item,()->{
                        Item current=s.library.get(item.channel,item.id);
                        return current!=null&&current.revision.equals(item.revision);
                    },current->{if(current&&seek!=null)seek.accept(row.position);},failure->message(a,R.string.org_open_moment_failed));
                    else if(action==1)bookmarkName(a,s,epoch,item,row.position,row.duration,row.name);
                    else confirm(a,s,epoch,item,R.string.org_confirm_delete_bookmark,a.getString(R.string.org_delete_bookmark_explanation),R.string.org_delete,()->{
                        background(a,s,epoch,item,()->{s.library.personal.deleteBookmark(item,row.id);return true;},done->message(a,R.string.org_bookmark_deleted),failure->message(a,R.string.org_delete_bookmark_failed));
                    });
                });
            });
        },failure->message(a,R.string.org_read_bookmarks_failed));
    }

    private static void groupName(SecureActivity a,State s,long epoch,int kind,long id,String original,Consumer<PersonalLibrary.Group> choose) {
        boolean album=kind==PersonalLibrary.ALBUM;
        int title=id==0?(album?R.string.org_create_album:R.string.org_create_tag):(album?R.string.org_rename_album:R.string.org_rename_tag);
        name(a,s,epoch,null,title,album?R.string.org_album_name:R.string.org_tag_name,original,(value,done,failed)->{
            background(a,s,epoch,()->s.library.personal.saveGroup(kind,id,value),saved->{done.run();if(choose!=null)choose.accept(null);},failed);
        });
    }

    private static void bookmarkName(SecureActivity a,State s,long epoch,Item item,int position,int duration,String original) {
        name(a,s,epoch,item,original.isEmpty()?R.string.org_save_moment:R.string.org_rename_bookmark,R.string.org_bookmark_name,original,(value,done,failed)->{
            background(a,s,epoch,item,()->s.library.personal.saveBookmark(item,position,duration,value),saved->{done.run();message(a,R.string.org_bookmark_saved);},failed);
        });
    }

    private interface SaveName {void save(String value,Runnable done,Consumer<Exception> failed);}
    private static void name(SecureActivity a,State s,long epoch,Item opened,int title,int hint,String original,SaveName save) {
        if(!active(a,s,epoch)||!itemCurrent(a,opened))return;
        EditText input=new EditText(a);input.setHint(hint);input.setContentDescription(a.getString(hint));input.setSingleLine(true);input.setText(original);input.setSelectAllOnFocus(true);
        input.setSaveEnabled(false);input.setFilterTouchesWhenObscured(true);input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        input.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);input.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        input.setFilters(new InputFilter[]{new InputFilter.LengthFilter(60)});
        LinearLayout box=new LinearLayout(a);box.setPadding(a.dp(24),a.dp(8),a.dp(24),0);box.addView(input,new LinearLayout.LayoutParams(-1,-2));
        AlertDialog dialog=new SecureDialogs.Builder(a).setTitle(title).setView(box).setNegativeButton(R.string.org_cancel,null).setPositiveButton(R.string.org_save,null).create();
        dialog.setOnShowListener(d->dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{
            if(!active(a,s,epoch)||!itemCurrent(a,opened))return;
            String value;
            try {value=SavedCollection.checkedName(input.getText().toString());}
            catch(IllegalArgumentException invalid){input.setError(OrganizationError.message(a,invalid,R.string.org_check_name));return;}
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
            save.save(value,dialog::dismiss,failure->{dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);input.setError(OrganizationError.message(a,failure,R.string.org_save_failed));});
        }));
        show(a,dialog);
    }

    private static boolean active(SecureActivity a,State s,long epoch) {return s!=null&&a.state==s&&s.unlocked&&!a.isFinishing()&&!a.isDestroyed()&&a.biometricCurrent(epoch);}
    private static boolean itemCurrent(SecureActivity a,Item opened) {return opened==null||!(a instanceof ViewerActivity)||((ViewerActivity)a).personalItemCurrent(opened);}
    private static boolean kind(int kind) {return kind==PersonalLibrary.ALBUM||kind==PersonalLibrary.TAG;}
    private static int groupTitle(int kind) {return kind==PersonalLibrary.ALBUM?R.string.org_albums:R.string.org_tags;}
    private static String time(int milliseconds) {int seconds=milliseconds/1000;return seconds>=3600?String.format(Locale.ROOT,"%d:%02d:%02d",seconds/3600,seconds/60%60,seconds%60):String.format(Locale.ROOT,"%02d:%02d",seconds/60,seconds%60);}
    private static void message(SecureActivity a,int value) {Toast.makeText(a,value,Toast.LENGTH_LONG).show();}
    private static void show(SecureActivity a,AlertDialog dialog) {a.trackPrivateDialog(dialog);dialog.show();}
    private static void menu(SecureActivity a,State s,long epoch,String title,String[] labels,IntConsumer selected) {menu(a,s,epoch,null,title,labels,selected);}
    private static void menu(SecureActivity a,State s,long epoch,Item opened,String title,String[] labels,IntConsumer selected) {if(active(a,s,epoch)&&itemCurrent(a,opened))GalleryUi.menu(a,title,labels,n->{if(active(a,s,epoch)&&itemCurrent(a,opened))selected.accept(n);});}
    private static void confirm(SecureActivity a,State s,long epoch,int title,String message,int action,Runnable confirmed) {confirm(a,s,epoch,null,title,message,action,confirmed);}
    private static void confirm(SecureActivity a,State s,long epoch,Item opened,int title,String message,int action,Runnable confirmed) {if(!active(a,s,epoch)||!itemCurrent(a,opened))return;AlertDialog dialog=new SecureDialogs.Builder(a).setTitle(title).setMessage(message).setNegativeButton(R.string.org_keep,null).setPositiveButton(action,(d,w)->{if(active(a,s,epoch)&&itemCurrent(a,opened))confirmed.run();}).create();show(a,dialog);}
    private interface Work<T> {T run()throws Exception;}
    private static <T> void background(SecureActivity a,State s,long epoch,Work<T> work,Consumer<T> done,Consumer<Exception> failed) {
        background(a,s,epoch,null,work,done,failed);
    }
    private static <T> void background(SecureActivity a,State s,long epoch,Item opened,Work<T> work,Consumer<T> done,Consumer<Exception> failed) {
        s.database.execute(()->{
            if(!active(a,s,epoch)||!itemCurrent(a,opened))return;
            try {T value=work.run();a.runOnUiThread(()->{if(active(a,s,epoch)&&itemCurrent(a,opened))done.accept(value);});}
            catch(Exception failure){a.runOnUiThread(()->{if(active(a,s,epoch)&&itemCurrent(a,opened))failed.accept(failure);});}
        });
    }
    private static final class Memberships {
        final List<PersonalLibrary.Group> rows;final String[] labels;final boolean[] checked;
        Memberships(List<PersonalLibrary.Group> rows,String[] labels,boolean[] checked){this.rows=rows;this.labels=labels;this.checked=checked;}
    }
}
