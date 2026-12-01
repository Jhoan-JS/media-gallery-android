package local.ttlab.telegram;

import android.app.AlertDialog;
import android.os.Bundle;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONObject;
import java.nio.CharBuffer;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.Map;
import local.ttlab.connectorui.R;

public final class MainActivity extends SecureActivity {
    private ConnectorRuntime runtime;
    private final Map<Integer,TextView> choices=new LinkedHashMap<>();
    private Object next;
    private int folder;
    private boolean incomplete;
    private Button retryChats;
    private LinearLayout chatRows;
    @Override public void onCreate(Bundle ignored) {
        super.onCreate(null);
    }
    @Override void authorizedScreen(){boot();}
    private void boot() {
        screen(R.string.connector_telegram_title,R.string.connector_telegram_session);
        button(R.string.connector_telegram_retry,this::boot,false);
        button(R.string.connector_telegram_review_credentials,()->{if(runtime!=null&&runtime.db.bound()==null)setup();else refresh();},false);
        task(()->{CallerGate.foreground(this);runtime=ConnectorRuntime.get(this);return runtime.configured();},configured->{if(configured)refresh();else setup();});
    }
    private void setup() {
        screen(R.string.connector_telegram_connect_title,R.string.connector_telegram_credentials_description);
        EditText apiId=input(R.string.connector_telegram_api_id,InputType.TYPE_CLASS_NUMBER),apiHash=input(R.string.connector_telegram_api_hash,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
        button(R.string.connector_telegram_save_credentials,()->{
            String id=apiId.getText().toString().trim(),hash=apiHash.getText().toString().trim();apiId.getText().clear();apiHash.getText().clear();hideKeyboard();
            task(()->{long number;try{number=Long.parseLong(id);}catch(NumberFormatException invalid){throw new IllegalArgumentException("E_TELEGRAM_CREDENTIALS");}runtime.configure(number,hash);return true;},saved->refresh());
        },true);
    }
    private void refresh() {task(()->runtime.execute(null,()->runtime.status()),this::state);}
    private void state(JSONObject state) {
        if(state.optBoolean("authorized")){connected(state);return;}
        String stage=state.optString("state","phone").toLowerCase(java.util.Locale.ROOT);
        if(stage.contains("password")){password();return;}
        if(stage.contains("code")){code();return;}
        phone();
    }
    private void phone() {
        screen(R.string.connector_telegram_sign_in,R.string.connector_telegram_phone_description);
        EditText phone=input(R.string.connector_telegram_phone,InputType.TYPE_CLASS_PHONE);
        button(R.string.connector_telegram_request_code,()->{
            String value=phone.getText().toString().replace(" ","");phone.getText().clear();hideKeyboard();
            task(()->{if(!value.matches("\\+[0-9]{7,15}"))throw new IllegalArgumentException("E_TELEGRAM_BAD_REQUEST");return runtime.execute(null,()->runtime.login("login_phone","phone",value));},result->{if(result.optBoolean("authorized"))state(result);else code();});
        },true);
        button(R.string.connector_telegram_check_session,this::refresh,false);
        if(runtime.db.bound()==null)button(R.string.connector_telegram_review_credentials,this::setup,false);
    }
    private void code() {
        screen(R.string.connector_telegram_code_title,R.string.connector_telegram_code_description);
        EditText code=input(R.string.connector_telegram_code,InputType.TYPE_CLASS_NUMBER|InputType.TYPE_NUMBER_VARIATION_PASSWORD);
        button(R.string.connector_telegram_verify_code,()->{
            String value=code.getText().toString().trim();code.getText().clear();hideKeyboard();
            task(()->runtime.execute(null,()->runtime.login("login_code","code",value)),result->{String nextState=result.optString("state","");if(result.optBoolean("authorized"))state(result);else if(nextState.toLowerCase(java.util.Locale.ROOT).contains("password"))password();else refresh();});
        },true);
        button(R.string.connector_telegram_other_number,this::phone,false);
    }
    private void password() {
        screen(R.string.connector_telegram_two_step,R.string.connector_telegram_password_description);
        EditText password=input(R.string.connector_telegram_password,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
        button(R.string.connector_telegram_verify_password,()->{
            char[] chars=new char[password.length()];password.getText().getChars(0,chars.length,chars,0);password.getText().clear();hideKeyboard();
            ByteBuffer encoded=StandardCharsets.UTF_8.encode(CharBuffer.wrap(chars));byte[] bytes=new byte[encoded.remaining()];encoded.get(bytes);Arrays.fill(chars,'\0');if(encoded.hasArray())Arrays.fill(encoded.array(),(byte)0);
            task(()->{try{return runtime.execute(null,()->runtime.password(bytes));}finally{Arrays.fill(bytes,(byte)0);}},this::state);
        },true);
    }
    private void connected(JSONObject state) {
        screen(R.string.connector_telegram_connected,R.string.connector_telegram_connected_description);
        add(text(accountLabel(state),18,TEXT),0,8);
        String account=state.optString("account","");
        if(BridgePolicy.account(account))add(text(getString(R.string.connector_telegram_linked_account,account.substring(0,12)),14,MUTED),0,16);
        try(android.database.Cursor selected=runtime.db.channels(account)) {
            int count=selected.getCount();
            add(text(getResources().getQuantityString(R.plurals.connector_telegram_selected_count,count,count),18,TEXT),0,16);
        }
        button(R.string.connector_telegram_choose_chats,this::selector,true);
        button(R.string.connector_telegram_revoke_gallery,()->trackDialog(new AlertDialog.Builder(this)
                .setTitle(R.string.connector_telegram_revoke_title)
                .setMessage(R.string.connector_telegram_revoke_message)
                .setNegativeButton(android.R.string.cancel,null)
                .setPositiveButton(R.string.connector_telegram_revoke,(d,w)->{
                    if(!canAdmin())return;
                    runtime.db.revoke();
                    feedback.setTextColor(PRIMARY);
                    feedback.setText(R.string.connector_telegram_revoked_reauthorize);
                }).show()),false);
        button(R.string.connector_telegram_refresh,this::refresh,false);
        add(text(getString(R.string.connector_telegram_initial_connection),14,MUTED),24,12);
    }
    private void selector() {
        choices.clear();folder=0;next=null;incomplete=false;
        screen(R.string.connector_telegram_library_chats,R.string.connector_telegram_library_chats_description);
        retryChats=button(R.string.connector_telegram_retry_loading,this::more,false);
        chatRows=new LinearLayout(this);chatRows.setOrientation(LinearLayout.VERTICAL);add(chatRows,0,16);
        try(android.database.Cursor selected=runtime.db.channels(runtime.db.bound())) {
            while(selected.moveToNext())chatRow(selected.getInt(0),getString(R.string.connector_telegram_selected_row,selected.getString(1)),true,false);
        }
        button(R.string.connector_telegram_save_selection,()->{
            ArrayList<Integer> selected=new ArrayList<>();
            for(Map.Entry<Integer,TextView> row:choices.entrySet()) {
                if(row.getValue() instanceof CheckBox && ((CheckBox)row.getValue()).isChecked())selected.add(row.getKey());
            }
            task(()->runtime.execute(null,()->{String account=runtime.authorized();runtime.db.select(account,selected);return runtime.status();}),this::connected);
        },true);
        button(R.string.connector_telegram_discard_selection,this::refresh,false);more();
    }
    private void more() {
        int requestedFolder=folder;Object requestedOffset=next;
        task(()->runtime.execute(null,()->runtime.chats(requestedFolder,requestedOffset)),result->{
            JSONArray chats=result.optJSONArray("chats");
            for(int i=0;chats!=null&&i<chats.length();i++) {
                JSONObject chat=chats.optJSONObject(i);if(chat==null)continue;
                int id=chat.optInt("id");
                boolean selected=chat.optBoolean("selected"),unavailable=chat.optBoolean("unavailable");
                String label=getString(unavailable?R.string.connector_telegram_restricted_row:R.string.connector_telegram_chat_row,
                        chat.optString("title"),getString(kind(chat)));
                TextView existing=choices.get(id);
                if(existing==null)chatRow(id,label,selected,unavailable);
                else if(selected)existing.setText(label);
            }
            incomplete|=result.optBoolean("incomplete");
            next=result.opt("next");if(next==null||next==JSONObject.NULL){next=null;folder++;}
            if(folder<=1){
                more();
                return;
            }
            retryChats.setVisibility(View.GONE);
            feedback.setTextColor(incomplete?ERROR:MUTED);
            int count=choices.size();
            feedback.setText(getResources().getQuantityString(incomplete?R.plurals.connector_telegram_loaded_incomplete
                    :R.plurals.connector_telegram_loaded,count,count));
        });
    }
    private void chatRow(int id,String label,boolean checked,boolean unavailable) {
        TextView row;
        if(unavailable&&!checked){
            row=text(label,16,MUTED);
            row.setGravity(android.view.Gravity.CENTER_VERTICAL);
        }else{
            CheckBox checkbox=new CheckBox(this);
            checkbox.setText(label);checkbox.setTextColor(TEXT);checkbox.setTextSize(16);checkbox.setButtonTintList(android.content.res.ColorStateList.valueOf(PRIMARY));checkbox.setChecked(checked);checkbox.setSaveEnabled(false);checkbox.setFilterTouchesWhenObscured(true);
            row=checkbox;
        }
        row.setMinHeight(dp(64));
        choices.put(id,row);chatRows.addView(row,new LinearLayout.LayoutParams(-1,-2));
    }
    private static int kind(JSONObject chat){
        String kind=chat.optString("kind");
        if("group".equals(kind)||chat.optBoolean("supergroup"))return R.string.connector_telegram_group;
        return "channel".equals(kind)?R.string.connector_telegram_channel:R.string.connector_telegram_private_chat;
    }
}
