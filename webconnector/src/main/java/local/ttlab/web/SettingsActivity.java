package local.ttlab.web;

import android.app.Activity;
import android.os.Bundle;
import android.text.InputType;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import local.ttlab.connectorui.R;

public final class SettingsActivity extends Activity {
    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        getWindow().setHideOverlayWindows(true);
        ScrollView scroll = new ScrollView(this);
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(20 * getResources().getDisplayMetrics().density);
        layout.setPadding(pad, pad, pad, pad);
        scroll.addView(layout);
        setContentView(scroll);
        scroll.setOnApplyWindowInsetsListener((view, insets) -> {
            android.graphics.Insets bars = insets.getInsets(android.view.WindowInsets.Type.systemBars());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return insets;
        });
        TextView title = new TextView(this);
        final WebSite site;
        try { site = WebSite.require(getIntent().getStringExtra("site")); }
        catch (IllegalArgumentException unknown) { finish(); return; }
        title.setText(site.label);
        title.setTextSize(26);
        title.setAccessibilityHeading(true);
        layout.addView(title);
        TextView notice = new TextView(this);
        notice.setText(site == WebSite.GELBOORU ? R.string.connector_web_gelbooru_notice : R.string.connector_web_rule34_notice);
        layout.addView(notice);
        TextView status = new TextView(this);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        layout.addView(status);
        final WebSettings settings;
        try { settings = WebSettings.get(this, site); }
        catch (Exception unavailable) { status.setText(R.string.connector_web_error_open_storage); return; }
        WebSettings.Config current = settings.config();
        boolean authorized = false;
        try {
            String caller = getCallingPackage();
            if (caller != null) {
                WebSettings.requireCaller(this, caller, getPackageManager().getPackageUid(caller, 0));
                authorized = true;
            }
        } catch (Exception invalid) { /* Launcher can revoke but cannot grant gallery access. */ }
        if (authorized) {
            String expectedAccount = getIntent().getStringExtra("expected-account");
            EditText user = field(layout, R.string.connector_web_user_id, InputType.TYPE_CLASS_NUMBER);
            EditText key = field(layout, R.string.connector_web_api_key, InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
            if (current != null) user.setText(current.user);
            Button enable = button(layout, getString(R.string.connector_web_enable));
            enable.setOnClickListener(view -> {
                try {
                    settings.enable(user.getText().toString().trim(), key.getText().toString().trim(), expectedAccount);
                    key.getText().clear();
                    setResult(RESULT_OK);
                    finish();
                } catch (IllegalArgumentException invalid) {
                    status.setText("E_WEB_ACCOUNT".equals(invalid.getMessage())
                            ? R.string.connector_web_error_account
                            : R.string.connector_web_error_credentials);
                } catch (Exception unavailable) { status.setText(R.string.connector_web_error_save_authorization); }
            });
            if (current != null && current.enabled && (expectedAccount == null || expectedAccount.equals(current.account))) {
                Button keep = button(layout, getString(R.string.connector_web_keep_authorization));
                keep.setOnClickListener(view -> { setResult(RESULT_OK); finish(); });
            }
        } else {
            status.setText(current != null && current.enabled
                    ? R.string.connector_web_authorized
                    : R.string.connector_web_disabled);
            WebSite other = site == WebSite.GELBOORU ? WebSite.RULE34 : WebSite.GELBOORU;
            button(layout, getString(R.string.connector_web_configure_site, other.label)).setOnClickListener(view -> {
                startActivity(new android.content.Intent(this, SettingsActivity.class).putExtra("site", other.id));
                finish();
            });
        }
        Button disable = button(layout, getString(R.string.connector_web_revoke));
        disable.setOnClickListener(view -> {
            try { settings.disable(); setResult(RESULT_FIRST_USER); finish(); }
            catch (Exception unavailable) { status.setText(R.string.connector_web_error_save_change); }
        });
    }

    @Override protected void onStop() {
        View focus = getCurrentFocus();
        if (focus instanceof EditText &&
                (((EditText) focus).getInputType() & InputType.TYPE_MASK_VARIATION)
                        == InputType.TYPE_TEXT_VARIATION_PASSWORD) ((EditText) focus).getText().clear();
        super.onStop();
    }

    private EditText field(LinearLayout layout, int hint, int input) {
        EditText field = new EditText(this);
        field.setHint(hint);
        field.setSingleLine(true);
        field.setInputType(input);
        field.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        field.setSaveEnabled(false);
        field.setFilterTouchesWhenObscured(true);
        layout.addView(field);
        return field;
    }

    private Button button(LinearLayout layout, String label) {
        Button button = new Button(this);
        button.setText(label);
        button.setFilterTouchesWhenObscured(true);
        layout.addView(button);
        return button;
    }
}
