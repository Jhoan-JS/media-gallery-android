package local.ttlab.gallery;

import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.net.Uri;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.widget.*;
import java.io.*;
import java.util.Arrays;

/** Secure, device-local passphrase entry; SAF transfers ciphertext only. */
public final class RecoveryActivity extends SecureActivity {
    private static final int CREATE=61,OPEN=62;
    private EditText password,confirmation;
    private TextView status;
    private Button export,restore;
    private char[] pendingPassword;
    private Uri pendingUri;
    private int pendingMode;
    private volatile boolean busy,cancelled,resumed;
    private String lastProgress="";

    @Override protected void onCreate(Bundle saved) {
        setTheme(R.style.GalleryLibraryTheme);super.onCreate(saved);if(state==null)return;
        LinearLayout shell=new LinearLayout(this);shell.setOrientation(LinearLayout.VERTICAL);shell.setBackgroundColor(getColor(R.color.gallery_surface));
        LinearLayout header=new LinearLayout(this);header.setGravity(Gravity.CENTER_VERTICAL);header.setPadding(dp(12),dp(8),dp(20),dp(8));
        Button back=GalleryUi.button(this,getString(R.string.vault_back),false);back.setOnClickListener(v->{if(!busy)finish();});header.addView(back,new LinearLayout.LayoutParams(-2,-2));
        TextView title=GalleryUi.text(this,getString(R.string.vault_backup_heading, UiSource.label(this, state.key)),26,getColor(R.color.gallery_foreground));title.setTypeface(android.graphics.Typeface.create("sans-serif-medium",android.graphics.Typeface.NORMAL));title.setAccessibilityHeading(true);LinearLayout.LayoutParams titleSize=new LinearLayout.LayoutParams(0,-2,1);titleSize.setMargins(dp(16),0,0,0);header.addView(title,titleSize);shell.addView(header);
        LinearLayout layout=new LinearLayout(this);layout.setOrientation(LinearLayout.VERTICAL);layout.setPadding(dp(24),dp(12),dp(24),dp(32));
        boolean tato = "tato".equals(state.key), local = SourceId.local(state.key), web = SourceId.web(state.key);
        String description = tato ? getString(R.string.vault_backup_tato_description)
                : local ? getString(R.string.vault_backup_local_description)
                : web ? getString(WebSource.GELBOORU.equals(state.key) ? R.string.vault_backup_scope_web : R.string.vault_backup_scope_rule)
                : getString(R.string.vault_backup_source_description, UiSource.label(this, state.key));
        layout.addView(copy(description,16,false));
        if (!web) {
            addNote(layout, local ? R.string.vault_backup_local_organization : R.string.vault_backup_chat_organization);
            if (tato) addNote(layout, R.string.vault_backup_scope_video_sites);
            addNote(layout, R.string.vault_backup_cache);
        }
        layout.addView(section(getString(R.string.vault_backup_phrase)));
        password=field(getString(R.string.vault_backup_minimum_length));layout.addView(password,new LinearLayout.LayoutParams(-1,-2));
        TextView confirmLabel=copy(getString(R.string.vault_backup_confirm_phrase),14,true);confirmLabel.setPadding(0,dp(16),0,dp(8));layout.addView(confirmLabel);
        confirmation=field(getString(R.string.vault_backup_repeat_phrase));layout.addView(confirmation,new LinearLayout.LayoutParams(-1,-2));
        TextView help=copy(getString(R.string.vault_backup_phrase_help),14,true);help.setPadding(0,dp(12),0,dp(24));layout.addView(help);
        export=GalleryUi.button(this,getString(R.string.vault_backup_create),true);export.setOnClickListener(v->choose(false));layout.addView(export,new LinearLayout.LayoutParams(-1,-2));
        addNote(layout, R.string.vault_backup_export_draft_help);
        layout.addView(section(getString(R.string.vault_backup_restore_library)));
        TextView restoreHelp=copy("tato".equals(state.key)?getString(R.string.vault_backup_restore_tato_help):getString(R.string.vault_backup_restore_source_help, UiSource.label(this, state.key)),14,true);restoreHelp.setPadding(0,0,0,dp(16));layout.addView(restoreHelp);
        restore=GalleryUi.button(this,getString(R.string.vault_backup_restore),false);restore.setOnClickListener(v->choose(true));layout.addView(restore,new LinearLayout.LayoutParams(-1,-2));
        status=copy(getString(R.string.vault_backup_local_file),14,true);status.setPadding(0,dp(24),0,0);status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);layout.addView(status);
        FrameLayout canvas=new FrameLayout(this);FrameLayout.LayoutParams formSize=new FrameLayout.LayoutParams(getResources().getConfiguration().screenWidthDp>=600?dp(560):-1,-2,Gravity.TOP|Gravity.CENTER_HORIZONTAL);canvas.addView(layout,formSize);
        ScrollView scroll=new ScrollView(this);scroll.setFillViewport(true);scroll.setClipToPadding(false);scroll.addView(canvas);shell.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));content(shell);buttons();
    }

    private TextView copy(String value,int size,boolean muted){TextView view=GalleryUi.text(this,value,size,getColor(muted?R.color.gallery_muted:R.color.gallery_foreground));view.setLineSpacing(dp(4),1);return view;}
    private void addNote(LinearLayout layout, int resource) {
        TextView note = copy(getString(resource),14,true);
        note.setPadding(0,dp(8),0,0);
        layout.addView(note);
    }
    private TextView section(String value){TextView view=copy(value,18,false);view.setTypeface(android.graphics.Typeface.create("sans-serif-medium",android.graphics.Typeface.NORMAL));view.setPadding(0,dp(28),0,dp(12));view.setAccessibilityHeading(true);return view;}
    private EditText field(String hint){EditText field=new EditText(this);field.setHint(hint);field.setSingleLine(true);field.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);field.setSaveEnabled(false);field.setTextSize(16);field.setTextColor(getColor(R.color.gallery_foreground));field.setHintTextColor(getColor(R.color.gallery_muted));field.setMinimumHeight(dp(56));field.setPadding(dp(16),dp(12),dp(16),dp(12));android.graphics.drawable.GradientDrawable normal=GalleryUi.background(getColor(R.color.gallery_surface_container),dp(12)),focused=GalleryUi.background(getColor(R.color.gallery_surface_container),dp(12));focused.setStroke(dp(2),getColor(R.color.gallery_primary));android.graphics.drawable.StateListDrawable background=new android.graphics.drawable.StateListDrawable();background.addState(new int[]{android.R.attr.state_focused},focused);background.addState(new int[]{},normal);field.setBackground(background);return field;}

    private void choose(boolean importing) {
        if(busy||state.maintenance)return;
        if(importing&&!empty()){status.setText("tato".equals(state.key)?getString(R.string.vault_backup_restore_tato_nonempty):getString(R.string.vault_backup_restore_source_nonempty, UiSource.label(this, state.key)));return;}
        if(!importing&&!state.unlocked){lock();return;}
        int mode=importing?OPEN:CREATE;
        Uri chosen=StrictVault.protectedMode()&&pendingMode==mode?pendingUri:null;
        if(StrictVault.protectedMode()&&chosen==null){wipePending();pendingMode=mode;picker();return;}
        char[] phrase=chars(password),confirm=chars(confirmation);
        boolean valid=strong(phrase)&&Arrays.equals(phrase,confirm);Arrays.fill(confirm,'\0');
        if(!valid){Arrays.fill(phrase,'\0');status.setText(getString(R.string.vault_backup_phrase_invalid));return;}
        wipePending();pendingPassword=phrase;pendingMode=mode;password.setText("");confirmation.setText("");
        if(chosen!=null){pendingUri=chosen;continuePending();return;}
        if(importing){
            boolean tato = "tato".equals(state.key);
            String source = UiSource.label(this, state.key);
            String pinHelp = getString(tato
                    ? R.string.vault_backup_restore_original_pin_prompt : R.string.vault_backup_restore_keep_pin);
            new SecureDialogs.Builder(this)
                    .setTitle(tato ? getString(R.string.vault_backup_restore_original)
                            : getString(R.string.vault_backup_restore_source, source))
                    .setMessage(getString(R.string.vault_backup_restore_confirm, source, pinHelp))
                    .setNegativeButton(R.string.vault_cancel,(d,w)->wipePending())
                    .setPositiveButton(R.string.vault_backup_choose_restore,(d,w)->picker())
                    .setOnCancelListener(d->wipePending()).show();
        }
        else picker();
    }

    private void picker() {
        setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_LOCKED);
        Intent intent=new Intent(pendingMode==CREATE?Intent.ACTION_CREATE_DOCUMENT:Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/octet-stream").putExtra(Intent.EXTRA_LOCAL_ONLY,true);
        if (pendingMode == CREATE) {
            String date = java.time.LocalDateTime.now().format(
                    java.time.format.DateTimeFormatter.ofPattern("uuuuMMdd-HHmmss", java.util.Locale.ROOT));
            intent.putExtra(Intent.EXTRA_TITLE, "tato-galeria-" + state.key + "-" + date + SafBackupExport.DRAFT_SUFFIX);
        }
        try{if(StrictVault.protectedMode())StrictDocumentActivity.select(this,intent,pendingMode);else startActivityForResult(intent,pendingMode);}
        catch(Exception e){wipePending();status.setText(getString(R.string.vault_no_document_picker));}
    }

    @Override protected void onActivityResult(int request,int result,Intent data) {
        super.onActivityResult(request,result,data);if(request!=CREATE&&request!=OPEN)return;
        if(result!=RESULT_OK||data==null||data.getData()==null){wipePending();return;}
        if(!localDocument(data.getData())){wipePending();if(status!=null)status.setText(getString(R.string.vault_backup_local_file_required));return;}
        if(pendingPassword==null||pendingMode!=request){status.setText(getString(R.string.vault_backup_phrase_again));return;}
        pendingUri=data.getData();continuePending();
    }

    private void acceptStrictDocument(Uri uri,int mode){
        if((mode!=CREATE&&mode!=OPEN)||!localDocument(uri))return;
        wipePending();
        pendingUri=uri;pendingMode=mode;
        status.setText(getString(R.string.vault_backup_document_selected));
    }
    @Override protected void onResume(){super.onResume();resumed=true;if(state!=null&&status!=null){
        if(getIntent().hasExtra("strict-backup-uri")){
            Uri uri=getIntent().getParcelableExtra("strict-backup-uri");int mode=getIntent().getIntExtra("strict-backup-mode",0);
            getIntent().removeExtra("strict-backup-uri");getIntent().removeExtra("strict-backup-mode");
            acceptStrictDocument(uri,mode);
        }
        buttons();if(!busy&&state.maintenance&&GalleryBackup.hasReady(this))restart();else continuePending();
    }}
    @Override void onUnlocked(){buttons();continuePending();}
    @Override protected void onPause(){resumed=false;if(busy){cancelled=true;state.unlocked=false;}super.onPause();}
    @Override protected void onDestroy(){if(!busy)wipePending();super.onDestroy();}

    private void continuePending() {
        if(!resumed||busy||pendingUri==null||pendingPassword==null)return;
        if(!state.unlocked&&!(pendingMode==OPEN&&empty()))return;
        if(!Profiles.active(this)){wipePending();finish();return;}
        final Uri uri=pendingUri;final int mode=pendingMode;final char[] phrase=pendingPassword;pendingUri=null;pendingPassword=null;
        busy=true;cancelled=false;lastProgress="";buttons();status.setText(getString(R.string.vault_backup_processing));
        state.database.execute(()->{
            boolean ready=false;
            try {
                GalleryBackup.Progress progress=(message,count)->{if(cancelled||!resumed)throw new IOException("Operación cancelada al salir de la pantalla");lastProgress=message;if(count%64==0)runOnUiThread(()->{if(!isDestroyed())status.setText(getString(R.string.vault_backup_progress_count, message, count));});};
                if(mode==CREATE) {
                    SafBackupExport.write(getContentResolver(), uri, () -> {
                        if (cancelled || !resumed) throw new IOException("Operación cancelada al salir de la pantalla");
                        GalleryBackup.checkExport(state);
                    }, output -> GalleryBackup.export(this, state, output, phrase, progress));
                } else {
                    try(InputStream input=getContentResolver().openInputStream(uri)){if(input==null)throw new IOException("No se pudo abrir el respaldo");GalleryBackup.stage(this,state,input,phrase,progress);ready=true;}
                }
                final boolean restartReady=ready;
                runOnUiThread(()->{if(isDestroyed())return;busy=false;buttons();if(restartReady)restart();else status.setText(getString(R.string.vault_backup_complete, lastProgress));});
            }catch(Exception failure){
                final boolean staged=ready;
                final int message;
                if (mode != CREATE) message = cancelled ? R.string.vault_backup_cancelled : R.string.vault_backup_error;
                else if (cancelled) message = R.string.vault_backup_export_cancelled;
                else if (failure instanceof SafBackupExport.InvalidDestination) message = R.string.vault_backup_export_destination;
                else if (failure instanceof SafBackupExport.PublishFailed) message = R.string.vault_backup_export_publish_failed;
                else message = R.string.vault_backup_export_incomplete;
                runOnUiThread(()->{if(isDestroyed())return;busy=false;buttons();if(staged)restart();else status.setText(message);});
            }finally{Arrays.fill(phrase,'\0');}
        });
    }

    private void restart() {
        String pin="tato".equals(state.key)?getString(R.string.vault_backup_use_original_pin):getString(R.string.vault_backup_current_pin_kept);
        status.setText(getString(R.string.vault_backup_restore_prepared, UiSource.label(this, state.key), pin));
        new SecureDialogs.Builder(this).setTitle(getString(R.string.vault_backup_restore_ready)).setMessage(getString(R.string.vault_backup_restore_finish, lastProgress, pin)).setCancelable(false).setPositiveButton(getString(R.string.vault_backup_close_to_finish),(d,w)->{finishAffinity();android.os.Process.killProcess(android.os.Process.myPid());}).show();
    }

    private boolean empty(){try{if("tato".equals(state.key)?state.securityVault.secret("pin")!=null:!state.unlocked||state.securityVault.secret("pin")==null)return false;return GalleryBackup.empty(state.library);}catch(Exception e){return false;}}
    private void buttons(){if(export==null)return;boolean available=!busy&&!state.maintenance;export.setEnabled(available&&state.unlocked);restore.setEnabled(available&&empty());password.setEnabled(available);confirmation.setEnabled(available);}
    private static char[] chars(EditText field){char[] value=new char[field.length()];field.getText().getChars(0,value.length,value,0);return value;}
    private static boolean strong(char[] value){if(value.length<12||value.length>1024)return false;int kinds=0,distinct=0;boolean letter=false,digit=false,other=false;for(int i=0;i<value.length;i++){char c=value[i];boolean found=false;for(int j=0;j<i;j++)if(value[j]==c){found=true;break;}if(!found)distinct++;if(Character.isLetter(c))letter=true;else if(Character.isDigit(c))digit=true;else other=true;}if(letter)kinds++;if(digit)kinds++;if(other)kinds++;return distinct>=6&&(value.length>=20||kinds>=2);}
    private void wipePending(){if(pendingPassword!=null)Arrays.fill(pendingPassword,'\0');pendingPassword=null;pendingUri=null;pendingMode=0;}
    boolean localDocument(Uri uri){return uri!=null&&"content".equals(uri.getScheme())&&("com.android.externalstorage.documents".equals(uri.getAuthority())||"com.android.providers.downloads.documents".equals(uri.getAuthority()))&&DocumentsContract.isDocumentUri(this,uri);}
}
