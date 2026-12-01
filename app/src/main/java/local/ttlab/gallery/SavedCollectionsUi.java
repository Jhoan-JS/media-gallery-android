package local.ttlab.gallery;

import android.app.AlertDialog;
import android.view.View;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Toast;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;

final class SavedCollectionsUi {
    private static boolean active(SecureActivity a,State s) {
        return a.biometricCurrent(a.unlockEpoch())&&a.state==s&&s.unlocked&&!a.isFinishing()&&!a.isDestroyed();
    }

    static void list(SecureActivity a,State s,Consumer<MediaFilter> apply,boolean manage) {
        s.database.execute(()->{
            try {
                List<SavedCollection> rows=s.library.collections();
                a.runOnUiThread(()->{
                    if(!active(a,s))return;
                    if(rows.isEmpty()){
                        Toast.makeText(a,R.string.org_no_saved_filters,Toast.LENGTH_LONG).show();
                        return;
                    }
                    List<String> labels=new ArrayList<>();
                    for(SavedCollection row:rows)labels.add(row.name);
                    if(!manage)labels.add(a.getString(R.string.org_manage_filters));
                    String title=a.getString(R.string.org_pair,a.getString(R.string.org_saved_filters_title),UiSource.label(a,s.key));
                    GalleryUi.menu(a,title,labels.toArray(new String[0]),n->{
                        if(n==rows.size()){
                            list(a,s,apply,true);
                            return;
                        }
                        SavedCollection row=rows.get(n);
                        if(!manage){
                            apply.accept(row.filter.copy());
                            return;
                        }
                        String[] actions={a.getString(R.string.org_apply_filter),a.getString(R.string.org_rename),a.getString(R.string.org_delete_filter)};
                        GalleryUi.menu(a,row.name,actions,action->{
                            if(action==0)apply.accept(row.filter.copy());
                            else if(action==1)name(a,s,row.id,row.name,row.filter);
                            else confirmDelete(a,s,row.id);
                        });
                    });
                });
            }catch(Exception failure){
                a.runOnUiThread(()->{
                    if(active(a,s))Toast.makeText(a,R.string.org_read_filters_failed,Toast.LENGTH_LONG).show();
                });
            }
        });
    }

    private static void confirmDelete(SecureActivity a,State s,long id) {
        AlertDialog confirm=new SecureDialogs.Builder(a).setTitle(R.string.org_confirm_delete_filter)
            .setMessage(R.string.org_delete_filter_explanation)
            .setNegativeButton(R.string.org_keep,null)
            .setPositiveButton(R.string.org_delete,(d,w)->s.database.execute(()->{
                try {
                    if(active(a,s))s.library.deleteCollection(id);
                }catch(Exception failure){
                    a.runOnUiThread(()->{
                        if(active(a,s))Toast.makeText(a,R.string.org_delete_filter_failed,Toast.LENGTH_LONG).show();
                    });
                }
            })).create();
        a.trackPrivateDialog(confirm);
        confirm.show();
    }

    static void name(SecureActivity a,State s,long id,String original,MediaFilter filter) {
        MediaFilter snapshot=filter.copy();
        EditText input=new EditText(a);
        input.setHint(R.string.org_filter_name);
        input.setSingleLine(true);
        input.setText(original);
        input.setSaveEnabled(false);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        input.setInputType(android.text.InputType.TYPE_CLASS_TEXT|android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        input.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        input.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(60)});
        LinearLayout box=new LinearLayout(a);
        int padding=Math.round(24*a.getResources().getDisplayMetrics().density);
        box.setPadding(padding,0,padding,0);
        box.addView(input,new LinearLayout.LayoutParams(-1,-2));
        AlertDialog dialog=new SecureDialogs.Builder(a).setTitle(id==0?R.string.org_save_filter:R.string.org_rename_filter)
            .setView(box).setNegativeButton(R.string.org_cancel,null).setPositiveButton(R.string.org_save,null).create();
        a.trackPrivateDialog(dialog);
        dialog.setOnShowListener(d->dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{
            String proposed;
            try {
                proposed=SavedCollection.checkedName(input.getText().toString());
                SavedCollection.encode(snapshot);
            }catch(IllegalArgumentException invalid){
                input.setError(OrganizationError.message(a,invalid,R.string.org_filters_invalid));
                return;
            }
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
            s.database.execute(()->{
                try {
                    if(!active(a,s))return;
                    s.library.saveCollection(id,proposed,snapshot);
                    a.runOnUiThread(()->{
                        if(active(a,s)){
                            dialog.dismiss();
                            Toast.makeText(a,R.string.org_filter_saved,Toast.LENGTH_SHORT).show();
                        }
                    });
                }catch(Exception failure){
                    a.runOnUiThread(()->{
                        if(active(a,s)){
                            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                            input.setError(OrganizationError.message(a,failure,R.string.org_save_failed));
                        }
                    });
                }
            });
        }));
        dialog.show();
    }
}
