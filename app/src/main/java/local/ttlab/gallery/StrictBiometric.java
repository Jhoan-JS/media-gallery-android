package local.ttlab.gallery;

import android.app.AlertDialog;
import android.content.Context;
import android.hardware.biometrics.BiometricManager;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.widget.Toast;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;
import javax.crypto.AEADBadTagException;
import javax.crypto.Cipher;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

final class StrictBiometric {
    private static final String ALIAS = "tato-gallery-strict-biometric-v1";
    private static final int BINDING = 32, NONCE = 12, SEALED_KEY = 48;
    private static final int RECORD = BINDING + NONCE + SEALED_KEY;

    private static File file(Context context) {
        return new File(context.getNoBackupFilesDir(),"vault-biometric-v1");
    }

    static boolean enabled(Context context) {
        try { read(context,StrictVault.biometricBinding()); return true; }
        catch (Exception unavailable) { return false; }
    }

    static void settings(SecureActivity activity) {
        if (!GalleryWorkspace.usable(activity) || !StrictVault.protectedMode()) return;
        boolean active = enabled(activity);
        boolean available = BiometricUnlock.availability(activity) == BiometricManager.BIOMETRIC_SUCCESS;
        AlertDialog.Builder dialog = new SecureDialogs.Builder(activity).setTitle(activity.getString(R.string.vault_strict_biometric_title))
                .setMessage(active ? activity.getString(R.string.vault_strict_biometric_enabled_help)
                        : available ? activity.getString(R.string.vault_strict_biometric_enable_help)
                        : activity.getString(R.string.vault_strict_biometric_settings_required))
                .setNegativeButton(activity.getString(R.string.vault_close),null);
        if (active) dialog.setPositiveButton(activity.getString(R.string.vault_disable),(d,w) -> {
            if (!GalleryWorkspace.usable(activity)) return;
            try { disable(activity); message(activity,activity.getString(R.string.vault_strict_biometric_disabled)); }
            catch (Exception error) { message(activity,activity.getString(R.string.vault_strict_biometric_disable_failed)); }
        });
        if (available) dialog.setNeutralButton(active?activity.getString(R.string.vault_fingerprint_reenable):activity.getString(R.string.vault_fingerprint_enable),(d,w) ->
                StrictUnlock.confirmPhrase(activity,activity.getString(R.string.vault_strict_phrase_confirm),
                        activity.getString(R.string.vault_strict_biometric_prompt_after_phrase),() -> enroll(activity)));
        activity.trackPrivateDialog(dialog.show());
    }

    private static void enroll(SecureActivity activity) {
        long epoch = activity.unlockEpoch();
        BooleanSupplier current = () -> activity.biometricCurrent(epoch) && State.unlocked && StrictVault.protectedMode();
        if (!current.getAsBoolean()) return;
        try {
            byte[] binding = StrictVault.biometricBinding();
            disable(activity);
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.ENCRYPT_MODE,BiometricUnlock.createKey(ALIAS));
            BiometricUnlock.prompt(activity,current,cipher,activity.getString(R.string.vault_strict_biometric_enable),activity.getString(R.string.vault_cancel),activity.getString(R.string.vault_credential_phrase),authorized -> {
                byte[] encrypted = StrictVault.sealBiometric(authorized,binding);
                byte[] iv = authorized.getIV();
                if (iv.length != NONCE || encrypted.length != SEALED_KEY) throw new GeneralSecurityException("Registro biométrico inválido");
                byte[] value = Arrays.copyOf(binding,RECORD);
                System.arraycopy(iv,0,value,BINDING,NONCE);
                System.arraycopy(encrypted,0,value,BINDING+NONCE,SEALED_KEY);
                File target = file(activity);
                Vault.atomic(target,value);
                GalleryBackup.syncDirectory(target.getParentFile());
                message(activity,activity.getString(R.string.vault_strict_biometric_enabled));
            },reason -> message(activity,reason));
        } catch (Exception failure) { message(activity,activity.getString(R.string.vault_strict_biometric_enable_failed)); }
    }

    static void unlock(SecureActivity activity,long epoch,Consumer<byte[]> success,Consumer<String> fallback) {
        BooleanSupplier current = () -> activity.strictChallengeCurrent(epoch);
        if (!current.getAsBoolean()) return;
        try {
            byte[] binding = StrictVault.biometricBinding();
            byte[] value = read(activity,binding);
            SecretKey key = (SecretKey)BiometricUnlock.store().getKey(ALIAS,null);
            if (key == null) throw new KeyPermanentlyInvalidatedException();
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE,key,new GCMParameterSpec(128,value,BINDING,NONCE));
            BiometricUnlock.prompt(activity,current,cipher,activity.getString(R.string.vault_strict_biometric_open),activity.getString(R.string.vault_strict_phrase_use),activity.getString(R.string.vault_credential_phrase),authorized -> {
                try {
                    if (!MessageDigest.isEqual(binding,StrictVault.biometricBinding()))
                        throw new GeneralSecurityException("La bóveda cambió");
                    bind(authorized,binding);
                    success.accept(authorized.doFinal(value,BINDING+NONCE,SEALED_KEY));
                } catch (Exception invalid) {
                    if (!invalidated(invalid)) throw invalid;
                    revokeStale(activity);
                    fallback.accept(activity.getString(R.string.vault_strict_biometric_changed));
                }
            },fallback);
        } catch (Exception unavailable) {
            if (invalidated(unavailable)) {
                revokeStale(activity);
                fallback.accept(activity.getString(R.string.vault_strict_biometric_changed));
            } else fallback.accept(activity.getString(R.string.vault_strict_biometric_open_failed));
        }
    }

    static void bind(Cipher cipher,byte[] binding) throws GeneralSecurityException {
        if (binding.length != BINDING) throw new GeneralSecurityException("Vínculo de bóveda inválido");
        cipher.updateAAD("TatoGallery/strict-biometric/v1".getBytes(StandardCharsets.US_ASCII));
        cipher.updateAAD(binding);
    }

    private static byte[] read(Context context,byte[] binding) throws Exception {
        File target = file(context);
        if (target.length() != RECORD) throw new IOException("Huella no configurada");
        byte[] value = Files.readAllBytes(target.toPath());
        if (value.length != RECORD || !MessageDigest.isEqual(binding,Arrays.copyOf(value,BINDING)))
            throw new IOException("Registro biométrico inválido");
        return value;
    }

    static void disable(Context context) throws Exception {
        BiometricUnlock.store().deleteEntry(ALIAS);
        File target = file(context);
        if (Files.deleteIfExists(target.toPath())) GalleryBackup.syncDirectory(target.getParentFile());
    }

    private static void revokeStale(Context context) {
        try { disable(context); } catch (Exception ignored) { }
    }

    private static boolean invalidated(Throwable error) {
        for (int depth=0;error!=null&&depth<8;depth++,error=error.getCause())
            if (error instanceof KeyPermanentlyInvalidatedException || error instanceof AEADBadTagException) return true;
        return false;
    }

    private static void message(SecureActivity activity,String text) {
        if (GalleryWorkspace.usable(activity)) Toast.makeText(activity,text,Toast.LENGTH_LONG).show();
    }
}
