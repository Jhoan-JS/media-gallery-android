package local.ttlab.gallery;

import android.app.AlertDialog;
import android.content.Context;
import android.os.PowerManager;
import android.text.InputType;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.Arrays;

final class StrictUnlock {
    static void settings(SecureActivity activity) {
        if (!GalleryWorkspace.usable(activity) || State.maintenance) return;
        if (StrictVault.protectedMode()) {
            new SecureDialogs.Builder(activity).setTitle("Desactivar modo estricto")
                    .setMessage("La Galería volverá al PIN y podrá trabajar en segundo plano.")
                    .setNegativeButton("Conservar",null)
                    .setPositiveButton("Desactivar",(dialog, which) -> confirmPhrase(activity,
                            "Confirma la frase de la bóveda","La frase autoriza volver al modo normal.",() -> {
                                try { StrictBiometric.disable(activity); StrictVault.disable(); StrictVault.restart(); }
                                catch (Exception error) { android.widget.Toast.makeText(activity,"No se pudo cambiar la protección.",android.widget.Toast.LENGTH_LONG).show(); }
                            })).show();
            return;
        }
        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.VERTICAL);
        int pad = activity.dp(24);
        body.setPadding(pad,0,pad,0);
        EditText phrase = field(activity,"Frase de la bóveda");
        EditText repeat = field(activity,"Repite la frase");
        body.addView(phrase);
        body.addView(repeat);
        TextView status = new TextView(activity);
        body.addView(status);
        AlertDialog dialog = new SecureDialogs.Builder(activity).setTitle("Activar modo estricto")
                .setMessage("Usa una frase única de al menos 20 caracteres. La necesitarás al volver a la galería. " +
                        "La primera apertura protege tus archivos guardados. La frase no se puede recuperar. Conserva un respaldo cifrado con su propia frase.")
                .setView(body).setNegativeButton("Cancelar",null).setPositiveButton("Activar",null).create();
        dialog.show();
        Button submit = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        submit.setOnClickListener(view -> {
            if (!GalleryWorkspace.usable(activity)) return;
            if (DownloadService.running || SyncService.running || State.maintenance) {
                status.setText("Pausa las descargas y la sincronización antes de activar este modo.");
                return;
            }
            char[] value = chars(phrase), confirmation = chars(repeat);
            boolean valid = StrictVault.validPhrase(value) && Arrays.equals(value,confirmation);
            Arrays.fill(confirmation,'\0');
            if (!valid) {
                Arrays.fill(value,'\0');
                status.setText("Introduce la misma frase en ambos campos. Usa al menos 20 caracteres.");
                return;
            }
            phrase.setText("");
            repeat.setText("");
            State.maintenance = true;
            submit.setEnabled(false);
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
            dialog.setCancelable(false);
            status.setText("Preparando la bóveda. Vuelve a abrir la Galería cuando se cierre.");
            Context context = activity.getApplicationContext();
            new Thread(() -> {
                try {
                    StrictVault.configure(context,value);
                    StrictVault.restart();
                } catch (Exception failure) {
                    State.maintenance = false;
                    activity.runOnUiThread(() -> {
                        if (!dialog.isShowing()) return;
                        status.setText("No se pudo activar. Comprueba el espacio y que no haya una restauración pendiente.");
                        submit.setEnabled(true);
                        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(true);
                        dialog.setCancelable(true);
                    });
                } finally { Arrays.fill(value,'\0'); }
            },"EnableStrictVault").start();
        });
    }

    static void confirmPhrase(SecureActivity activity,String title,String explanation,Runnable verified) {
        long epoch = activity.unlockEpoch();
        if (!GalleryWorkspace.usable(activity) || !StrictVault.protectedMode()) return;
        LinearLayout fields = new LinearLayout(activity);
        fields.setOrientation(LinearLayout.VERTICAL);
        int pad = activity.dp(24);
        fields.setPadding(pad,0,pad,0);
        EditText phrase = field(activity,"Frase de la bóveda");
        TextView status = activity.text("",14,activity.getColor(R.color.gallery_error));
        fields.addView(phrase);
        fields.addView(status);
        AlertDialog dialog = new SecureDialogs.Builder(activity).setTitle(title).setMessage(explanation)
                .setView(fields).setNegativeButton("Cancelar",null).setPositiveButton("Continuar",null).create();
        dialog.setOnDismissListener(d -> phrase.setText(""));
        dialog.show();
        activity.trackPrivateDialog(dialog);
        Button submit = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        submit.setOnClickListener(view -> {
            if (!dialog.isShowing() || !activity.biometricCurrent(epoch) || !State.unlocked) return;
            char[] value = chars(phrase);
            phrase.setText("");
            submit.setEnabled(false);
            new Thread(() -> {
                String error = null;
                try { StrictVault.confirmPhrase(activity.getApplicationContext(),value); }
                catch (Exception failure) { error = phraseFailure(failure); }
                finally { Arrays.fill(value,'\0'); }
                String result = error;
                activity.runOnUiThread(() -> {
                    if (!dialog.isShowing() || !activity.biometricCurrent(epoch) || !State.unlocked) return;
                    if (result == null) { dialog.dismiss(); verified.run(); }
                    else { status.setText(result); submit.setEnabled(true); }
                });
            },"ConfirmStrictPhrase").start();
        });
        phrase.setOnEditorActionListener((view,action,event)->{if(submit.isEnabled())submit.performClick();return true;});
    }

    static LinearLayout screen(SecureActivity activity) {
        LinearLayout layout = GalleryWorkspace.page(activity);
        int pad = activity.dp(24);
        layout.setPadding(pad,pad,pad,pad);
        TextView title = activity.text("Bóveda bloqueada",24,activity.getColor(R.color.gallery_foreground));
        layout.addView(title);
        TextView status = activity.text("Introduce la frase del modo estricto.",16,activity.getColor(R.color.gallery_muted));
        layout.addView(status);
        EditText phrase = field(activity,"Frase de la bóveda");
        layout.addView(phrase);
        Button open = GalleryUi.button(activity,"Abrir bóveda",true);
        layout.addView(open);
        Button fingerprint = GalleryUi.button(activity,"Usar huella",false);
        layout.addView(fingerprint);
        Runnable reset = () -> {
            open.setEnabled(true);
            fingerprint.setEnabled(true);
            fingerprint.setVisibility(StrictBiometric.enabled(activity) ? android.view.View.VISIBLE : android.view.View.GONE);
        };
        reset.run();
        fingerprint.setOnClickListener(view -> {
            long epoch = activity.unlockEpoch();
            if (!activity.strictChallengeCurrent(epoch)) return;
            phrase.setText("");
            open.setEnabled(false);
            fingerprint.setEnabled(false);
            StrictBiometric.unlock(activity,epoch,key -> openKey(activity,epoch,key,status,reset),
                    reason -> { status.setText(reason); reset.run(); });
        });
        open.setOnClickListener(view -> {
            long epoch = activity.unlockEpoch();
            if (!activity.strictChallengeCurrent(epoch)) return;
            char[] value = chars(phrase);
            phrase.setText("");
            open.setEnabled(false);
            fingerprint.setEnabled(false);
            status.setText("Abriendo la bóveda…");
            new Thread(() -> {
                try {
                    byte[] key = StrictVault.unlock(activity.getApplicationContext(),value);
                    activity.runOnUiThread(() -> openKey(activity,epoch,key,status,reset));
                } catch (Exception failure) {
                    activity.runOnUiThread(() -> {
                        status.setText(phraseFailure(failure));
                        reset.run();
                    });
                } finally { Arrays.fill(value,'\0'); }
            },"UnlockStrictVault").start();
        });
        phrase.setOnEditorActionListener((view,action,event)->{ if (open.isEnabled()) open.performClick(); return true; });
        return layout;
    }

    private static void openKey(SecureActivity activity,long epoch,byte[] key,TextView status,Runnable reset) {
        int keepScreen = android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON;
        try {
            if (!activity.strictChallengeCurrent(epoch)) { if (!activity.isDestroyed()) reset.run(); return; }
            StrictVault.install(key);
            status.setText("Comprobando tu biblioteca…");
            activity.getWindow().addFlags(keepScreen);
        } finally { Arrays.fill(key,(byte)0); }
        new Thread(() -> {
            try {
                StrictVault.migrate(activity.getApplicationContext());
                activity.runOnUiThread(() -> {
                    if (!activity.strictChallengeCurrent(epoch)) { StrictVault.lock(); return; }
                    activity.getWindow().clearFlags(keepScreen);
                    State.unlocked = true;
                    activity.recreate();
                });
            } catch (Exception failed) {
                activity.runOnUiThread(() -> {
                    StrictVault.clearSession();
                    activity.getWindow().clearFlags(keepScreen);
                    status.setText("No se pudo terminar la protección. Libera espacio y vuelve a intentar con la misma frase.");
                    reset.run();
                });
            }
        },"MigrateStrictVault").start();
    }

    private static String phraseFailure(Exception failure) {
        String message = failure.getMessage();
        return failure instanceof SecurityException && message != null && message.startsWith("Espera ")
                ? message : "No se pudo abrir con esa frase.";
    }

    private static EditText field(SecureActivity activity,String hint) {
        EditText field = new EditText(activity);
        field.setHint(hint);
        field.setTextColor(activity.getColor(R.color.gallery_foreground));
        field.setHintTextColor(activity.getColor(R.color.gallery_muted));
        field.setSingleLine();
        field.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
        field.setImportantForAutofill(android.view.View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        field.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_DONE|android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        field.setSaveEnabled(false);
        field.setFilterTouchesWhenObscured(true);
        field.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(128)});
        return field;
    }

    private static char[] chars(EditText field) {
        char[] value = new char[field.length()];
        field.getText().getChars(0,value.length,value,0);
        return value;
    }

    static boolean screenOn(Context context) {
        PowerManager power = context.getSystemService(PowerManager.class);
        return power != null && power.isInteractive();
    }
}
