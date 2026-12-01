package local.ttlab.gallery;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.widget.Toast;

/** Holds the document picker while the main process and its unlocked vault are closed. */
public final class StrictDocumentActivity extends Activity {
    static void select(SecureActivity owner, Intent picker, int request) {
        owner.startActivity(new Intent(owner,StrictDocumentActivity.class)
                .putExtra("picker",picker).putExtra("request",request)
                .putExtra("source",owner.state.key).putExtra("backup",owner instanceof RecoveryActivity));
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;
        Intent picker = getIntent().getParcelableExtra("picker");
        if (picker == null || !picker.getBooleanExtra(Intent.EXTRA_LOCAL_ONLY,false)
                || !(Intent.ACTION_OPEN_DOCUMENT.equals(picker.getAction()) || Intent.ACTION_CREATE_DOCUMENT.equals(picker.getAction()))) {
            finish();
            return;
        }
        try { startActivityForResult(picker,1); }
        catch (android.content.ActivityNotFoundException unavailable) {
            Toast.makeText(this,getString(R.string.vault_no_document_picker),Toast.LENGTH_LONG).show();
            finish();
        }
    }

    @Override protected void onActivityResult(int request,int result,Intent selected) {
        super.onActivityResult(request,result,selected);
        if (request == 1 && result == RESULT_OK && selected != null) {
            boolean backup = getIntent().getBooleanExtra("backup",false);
            Intent reopen = new Intent(this,backup?RecoveryActivity.class:LocalImportActivity.class)
                    .putExtra("source",getIntent().getStringExtra("source"))
                    .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP)
                    .addFlags(selected.getFlags() & (Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION))
                    .setData(selected.getData());
            reopen.setClipData(selected.getClipData());
            if (backup) reopen.putExtra("strict-backup-uri",selected.getData())
                    .putExtra("strict-backup-mode",getIntent().getIntExtra("request",0));
            else reopen.putExtra("strict-picked-files",selected);
            startActivity(reopen);
        }
        finish();
    }
}
