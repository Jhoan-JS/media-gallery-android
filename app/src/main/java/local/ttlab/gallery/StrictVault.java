package local.ttlab.gallery;

import android.content.Context;
import android.os.Process;
import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.SecretKey;

final class StrictVault {
    private static final int STANDARD = 0, PROTECTED = 1, INVALID = 2, LEGACY = -1;
    private static final int SALT = 16, KEY = 32;
    private static final Object ATTEMPTS = new Object();
    private static File record, completed;
    private static int mode = LEGACY;
    private static byte[] session;
    private static volatile boolean ready;

    static void initialize(Context context) {
        File root = context.getNoBackupFilesDir();
        record = new File(root, "vault-envelope");
        completed = new File(root, "vault-envelope-ready");
        if (!record.exists() && !completed.exists()) return;
        mode = INVALID;
        try (java.io.FileInputStream input = new java.io.FileInputStream(record)) {
            int header = input.read();
            if (header == STANDARD && completed.isFile() || header == PROTECTED) mode = header;
        } catch (IOException ignored) { }
        ready = completed.isFile();
    }

    static boolean protectedMode() { return mode == PROTECTED || mode == INVALID; }
    static synchronized boolean locked() { return protectedMode() && (!ready || session == null); }

    static void requireAccess() {
        if (locked()) throw new SecurityException("La bóveda está bloqueada");
    }

    static boolean validPhrase(char[] phrase) {
        if (phrase.length < 20 || phrase.length > 128) return false;
        int distinct = 0;
        for (int i = 0; i < phrase.length; i++) {
            int previous = 0;
            while (previous < i && phrase[previous] != phrase[i]) previous++;
            if (previous == i && ++distinct == 6) return true;
        }
        return false;
    }

    static void configure(Context context, char[] phrase) throws Exception {
        if (protectedMode() || !validPhrase(phrase)) throw new SecurityException("Frase inválida");
        for (String source : UiSource.SOURCES) {
            String suffix = SourceId.suffix(source);
            if (new File(context.getNoBackupFilesDir(), "restore-stage" + suffix).exists()
                    || new File(context.getNoBackupFilesDir(), "restore-old-" + SourceId.vault(source)).exists()) {
                throw new IOException("Termina primero la restauración pendiente");
            }
        }
        SecretKey master = Vault.master(true);
        byte[] key = mode == STANDARD ? readKey(master, STANDARD, null) : StrictCrypto.random(KEY);
        try { storeKey(master, PROTECTED, phrase, key); }
        finally { Arrays.fill(key, (byte) 0); }
    }

    static synchronized void disable() throws Exception {
        requireAccess();
        if (mode != PROTECTED || session == null) throw new SecurityException("La bóveda está bloqueada");
        storeKey(Vault.master(true), STANDARD, null, session);
    }

    static byte[] unlock(Context context, char[] phrase) throws Exception {
        if (mode != PROTECTED || !validPhrase(phrase)) throw new SecurityException("Frase inválida");
        synchronized (ATTEMPTS) {
            SecretKey master = Vault.master(true);
            File file = new File(record.getParentFile(),"vault-phrase-attempts");
            if (file.exists() && file.length() != 48) throw new IOException("Estado de intentos inválido");
            byte[] stored = file.exists() ? ChunkCipher.decrypt(master,"vault-phrase-attempts-v1",Files.readAllBytes(file.toPath())) : null;
            PinThrottle throttle = PinThrottle.read(stored);
            int boot = android.provider.Settings.Global.getInt(context.getContentResolver(),android.provider.Settings.Global.BOOT_COUNT,0);
            long time = android.os.SystemClock.elapsedRealtime();
            long wait = throttle.remaining(time,boot);
            if (wait > 0) {
                if (!Arrays.equals(stored,throttle.bytes()))
                    Vault.atomic(file,ChunkCipher.encrypt(master,"vault-phrase-attempts-v1",throttle.bytes()));
                throw new SecurityException("Espera " + ((wait+999)/1000) + " segundos para volver a intentar.");
            }
            byte[] unlocked;
            try { unlocked = readKey(master, PROTECTED, phrase); }
            catch (javax.crypto.AEADBadTagException incorrect) {
                throttle.failed(time,boot);
                Vault.atomic(file,ChunkCipher.encrypt(master,"vault-phrase-attempts-v1",throttle.bytes()));
                throw incorrect;
            }
            try { Files.deleteIfExists(file.toPath()); }
            catch (IOException failure) { Arrays.fill(unlocked,(byte)0); throw failure; }
            return unlocked;
        }
    }

    static void confirmPhrase(Context context,char[] phrase) throws Exception {
        byte[] verified=unlock(context,phrase);
        try {
            synchronized (StrictVault.class) {
                requireAccess();
                if(session==null||!MessageDigest.isEqual(session,verified))throw new SecurityException("La bóveda cambió");
            }
        } finally { Arrays.fill(verified,(byte)0); }
    }

    static byte[] biometricBinding() throws Exception {
        if(mode!=PROTECTED||!ready||record.length()<29||record.length()>160)
            throw new SecurityException("La bóveda aún requiere su frase");
        byte[] bytes=Files.readAllBytes(record.toPath());
        if(bytes.length<29||bytes.length>160||bytes[0]!=PROTECTED)throw new IOException("Registro de bóveda inválido");
        return MessageDigest.getInstance("SHA-256").digest(bytes);
    }

    static synchronized byte[] sealBiometric(Cipher authorized,byte[] binding)throws Exception{
        requireAccess();
        if(session==null||!MessageDigest.isEqual(binding,biometricBinding()))throw new SecurityException("La bóveda cambió");
        StrictBiometric.bind(authorized,binding);
        return authorized.doFinal(session);
    }

    static synchronized void install(byte[] key) {
        clearSession();
        session = key.clone();
    }

    static synchronized void clearSession() {
        if (session != null) Arrays.fill(session, (byte) 0);
        session = null;
    }

    static void lock() {
        final boolean terminate;
        synchronized (StrictVault.class) {
            terminate = protectedMode() && session != null;
            if (terminate) clearSession();
        }
        if (terminate) Process.killProcess(Process.myPid());
    }

    static void restart() { Process.killProcess(Process.myPid()); }

    private static byte[] readKey(SecretKey master, int expected, char[] phrase) throws Exception {
        if (record.length() < 29 || record.length() > 160) throw new IOException("Registro de bóveda inválido");
        byte[] encoded = Files.readAllBytes(record.toPath());
        if (encoded[0] != expected) throw new IOException("Modo de bóveda inválido");
        byte[] privateRecord = ChunkCipher.decrypt(master, "vault-envelope-v1/" + expected,
                Arrays.copyOfRange(encoded, 1, encoded.length));
        try {
            if (expected == STANDARD && privateRecord.length == KEY) return privateRecord.clone();
            if (expected != PROTECTED || privateRecord.length != SALT + StrictCrypto.OVERHEAD + KEY)
                throw new IOException("Registro de bóveda inválido");
            byte[] derived = StrictCrypto.passwordKey(phrase, Arrays.copyOf(privateRecord, SALT));
            try { return StrictCrypto.unwrap(derived, "session-key", Arrays.copyOfRange(privateRecord, SALT, privateRecord.length)); }
            finally { Arrays.fill(derived, (byte) 0); }
        } finally { Arrays.fill(privateRecord, (byte) 0); }
    }

    private static void storeKey(SecretKey master, int next, char[] phrase, byte[] key) throws Exception {
        byte[] value = key.clone();
        try {
            if (next == PROTECTED) {
                byte[] salt = StrictCrypto.random(SALT);
                byte[] derived = StrictCrypto.passwordKey(phrase, salt);
                try {
                    byte[] sealed = StrictCrypto.wrap(derived, "session-key", key);
                    Arrays.fill(value, (byte) 0);
                    value = Arrays.copyOf(salt, SALT + sealed.length);
                    System.arraycopy(sealed, 0, value, SALT, sealed.length);
                } finally { Arrays.fill(derived, (byte) 0); }
            }
            byte[] envelope = ChunkCipher.encrypt(master, "vault-envelope-v1/" + next, value);
            byte[] encoded = new byte[envelope.length + 1];
            encoded[0] = (byte) next;
            System.arraycopy(envelope, 0, encoded, 1, envelope.length);
            Vault.atomic(record, encoded);
            GalleryBackup.syncDirectory(record.getParentFile());
        } finally { Arrays.fill(value, (byte) 0); }
    }

    static String scope(String directory) {
        if (directory.startsWith("restore-stage"))
            return "vault" + directory.substring("restore-stage".length(), directory.indexOf('/'));
        return directory;
    }

    static byte[] read(File file, String scope, SecretKey master) throws Exception {
        byte[] bytes = Files.readAllBytes(file.toPath());
        if (mode == LEGACY) return bytes;
        synchronized (StrictVault.class) {
            requireAccess();
            return StrictCrypto.unwrap(key(master), label(file, scope), bytes);
        }
    }

    static void write(File file, String scope, SecretKey master, byte[] bytes) throws Exception {
        if (mode != LEGACY) synchronized (StrictVault.class) {
            requireAccess();
            bytes = StrictCrypto.wrap(key(master), label(file, scope), bytes);
        }
        Vault.atomic(file, bytes);
    }

    private static byte[] key(SecretKey master) throws Exception {
        if (session == null) session = readKey(master, STANDARD, null);
        return session;
    }

    private static String label(File file, String scope) { return scope + "/" + file.getName(); }

    static void migrate(Context context) throws Exception {
        if (ready) return;
        for (String source : UiSource.SOURCES) {
            String scope = SourceId.vault(source);
            File root = new File(context.getNoBackupFilesDir(), scope);
            migrateDirectory(root, scope, false);
            migrateDirectory(new File(root, "cache"), scope, true);
            migrateDirectory(new File(root, "offline"), scope, true);
        }
        synchronized (StrictVault.class) {
            if (session == null) throw new SecurityException("La bóveda está bloqueada");
            Vault.atomic(completed, new byte[]{1});
            GalleryBackup.syncDirectory(completed.getParentFile());
            ready = true;
        }
    }

    private static void migrateDirectory(File directory, String scope, boolean media) throws Exception {
        if (!directory.exists()) return;
        try (java.nio.file.DirectoryStream<java.nio.file.Path> entries = Files.newDirectoryStream(directory.toPath())) {
            for (java.nio.file.Path entry : entries) {
                String name = entry.getFileName().toString();
                String pattern = media ? "[a-f0-9]{64}\\.gcm" : "(?:database\\.key|[a-z-]{1,24}\\.secret)";
                if (name.matches(pattern + "\\.part")) { Files.deleteIfExists(entry); continue; }
                if (!name.matches(pattern)) continue;
                if (Files.size(entry) > Source.CHUNK + 28 + StrictCrypto.OVERHEAD)
                    throw new IOException("Un archivo necesita revisión antes de activar el modo estricto");
                byte[] bytes = Files.readAllBytes(entry);
                synchronized (StrictVault.class) {
                    if (session == null) throw new SecurityException("La bóveda está bloqueada");
                    if (!StrictCrypto.wrapped(bytes)) {
                        java.nio.file.attribute.FileTime used = Files.getLastModifiedTime(entry);
                        Vault.atomic(entry.toFile(), StrictCrypto.wrap(session, label(entry.toFile(), scope), bytes));
                        Files.setLastModifiedTime(entry,used);
                    } else StrictCrypto.unwrap(session, label(entry.toFile(), scope), bytes);
                }
            }
        }
        GalleryBackup.syncDirectory(directory);
    }
}
