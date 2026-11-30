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
    private static final String CHANGED = "La biometría cambió. Introduce tu frase y vuelve a activar la huella.";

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
        AlertDialog.Builder dialog = new SecureDialogs.Builder(activity).setTitle("Huella en modo estricto")
                .setMessage(active ? "Puedes abrir la bóveda con la huella o con tu frase. Si registras una huella nueva en Android, tendrás que activar esta opción otra vez con tu frase."
                        : available ? "Activa la biometría fuerte de Android para abrir la bóveda. Confirma tu frase y luego tu huella."
                        : "Configura una huella o biometría fuerte en Android. Tu frase sigue disponible.")
                .setNegativeButton("Cerrar",null);
        if (active) dialog.setPositiveButton("Desactivar",(d,w) -> {
            if (!GalleryWorkspace.usable(activity)) return;
            try { disable(activity); message(activity,"Huella desactivada"); }
            catch (Exception error) { message(activity,"No se pudo desactivar la huella."); }
        });
        if (available) dialog.setNeutralButton(active?"Volver a activar":"Activar huella",(d,w) ->
                StrictUnlock.confirmPhrase(activity,"Confirma la frase de la bóveda",
                        "Después de confirmar la frase, Android te pedirá la huella.",() -> enroll(activity)));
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
            BiometricUnlock.prompt(activity,current,cipher,"Activar huella para la bóveda","Cancelar","tu frase",authorized -> {
                byte[] encrypted = StrictVault.sealBiometric(authorized,binding);
                byte[] iv = authorized.getIV();
                if (iv.length != NONCE || encrypted.length != SEALED_KEY) throw new GeneralSecurityException("Registro biométrico inválido");
                byte[] value = Arrays.copyOf(binding,RECORD);
                System.arraycopy(iv,0,value,BINDING,NONCE);
                System.arraycopy(encrypted,0,value,BINDING+NONCE,SEALED_KEY);
                File target = file(activity);
                Vault.atomic(target,value);
                GalleryBackup.syncDirectory(target.getParentFile());
                message(activity,"Huella activada para la bóveda");
            },reason -> message(activity,reason));
        } catch (Exception failure) { message(activity,"No se pudo activar la huella. La frase sigue disponible."); }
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
            BiometricUnlock.prompt(activity,current,cipher,"Abrir bóveda con huella","Usar frase","tu frase",authorized -> {
                try {
                    if (!MessageDigest.isEqual(binding,StrictVault.biometricBinding()))
                        throw new GeneralSecurityException("La bóveda cambió");
                    bind(authorized,binding);
                    success.accept(authorized.doFinal(value,BINDING+NONCE,SEALED_KEY));
                } catch (Exception invalid) {
                    if (!invalidated(invalid)) throw invalid;
                    revokeStale(activity);
                    fallback.accept(CHANGED);
                }
            },fallback);
        } catch (Exception unavailable) {
            if (invalidated(unavailable)) {
                revokeStale(activity);
                fallback.accept(CHANGED);
            } else fallback.accept("No se pudo abrir la huella. Introduce tu frase.");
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
