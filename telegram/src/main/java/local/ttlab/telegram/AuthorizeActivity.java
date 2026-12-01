package local.ttlab.telegram;

import android.os.Bundle;
import local.ttlab.connectorui.R;

public final class AuthorizeActivity extends SecureActivity {
    public static final String ACTION="local.ttlab.telegram.AUTHORIZE";
    private ConnectorRuntime runtime;
    private CallerGate.Caller caller;
    private String selection;
    @Override public void onCreate(Bundle ignored) {
        super.onCreate(null);setResult(RESULT_CANCELED);
    }
    @Override void authorizedScreen(){
        screen(R.string.connector_telegram_connect_gallery,R.string.connector_telegram_connect_gallery_description);
        task(()->{
            if(!ACTION.equals(getIntent().getAction()))throw new SecurityException("E_GALLERY_CALLER");
            caller=CallerGate.activity(this,getCallingPackage());runtime=ConnectorRuntime.get(this);
            return runtime.execute(null,()->{runtime.authorized();return runtime.status();});
        },this::offer);
    }
    private void offer(org.json.JSONObject details) {
        String account=details.optString("account");if(!BridgePolicy.account(account)){finish();return;}
        screen(R.string.connector_telegram_authorize,R.string.connector_telegram_authorize_description);
        add(text(accountLabel(details),18,TEXT),0,8);
        add(text(getString(R.string.connector_telegram_linked_account,account.substring(0,12)),18,TEXT),0,12);
        add(text(getString(R.string.connector_telegram_gallery_user,caller.packageName,android.os.Process.myUid()/100000),14,MUTED),0,20);
        int count=0;
        synchronized(runtime.db) {
            try(android.database.Cursor channels=runtime.db.channels(account)) {while(channels.moveToNext()){count++;add(text(channels.getString(1),16,TEXT),4,8);}}
            try{selection=runtime.db.selectionToken(account);}catch(Exception failed){feedback.setText(message(BridgePolicy.error(failed)));return;}
        }
        if(count==0){feedback.setTextColor(ERROR);feedback.setText(R.string.connector_telegram_error_selection_required);}
        else button(R.string.connector_telegram_authorize_chats,()->task(()->runtime.execute(null,()->{runtime.grant(caller,account,selection);return true;}),granted->{setResult(RESULT_OK);finish();}),true);
        button(android.R.string.cancel,this::finish,false);
        button(R.string.connector_telegram_revoke_access,()->{runtime.db.revoke();feedback.setTextColor(PRIMARY);feedback.setText(R.string.connector_telegram_revoked);},false);
        add(text(getString(R.string.connector_telegram_authorization_persists),14,MUTED),24,0);
    }
}
