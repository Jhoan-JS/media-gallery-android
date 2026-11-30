package local.ttlab.gallery;

import java.security.GeneralSecurityException;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.SecretKeyFactory;
import javax.crypto.spec.PBEKeySpec;
import javax.crypto.spec.SecretKeySpec;

final class StrictCrypto {
    private static final byte[] FORMAT = {'T','G','S','V', 1, 0, 0, 0};
    static final int OVERHEAD = FORMAT.length + 28;

    static byte[] random(int length) {
        byte[] bytes = new byte[length];
        new SecureRandom().nextBytes(bytes);
        return bytes;
    }

    static boolean wrapped(byte[] bytes) {
        if (bytes.length < FORMAT.length) return false;
        for (int i = 0; i < FORMAT.length; i++) if (bytes[i] != FORMAT[i]) return false;
        return true;
    }

    static byte[] wrap(byte[] key, String label, byte[] bytes) throws GeneralSecurityException {
        byte[] sealed = ChunkCipher.encrypt(new SecretKeySpec(key, "AES"), "strict-v1/" + label, bytes);
        byte[] result = Arrays.copyOf(FORMAT, FORMAT.length + sealed.length);
        System.arraycopy(sealed, 0, result, FORMAT.length, sealed.length);
        return result;
    }

    static byte[] unwrap(byte[] key, String label, byte[] bytes) throws GeneralSecurityException {
        if (!wrapped(bytes) || bytes.length < OVERHEAD) throw new GeneralSecurityException("Formato de bóveda inválido");
        return ChunkCipher.decrypt(new SecretKeySpec(key, "AES"), "strict-v1/" + label,
                Arrays.copyOfRange(bytes, FORMAT.length, bytes.length));
    }

    static byte[] passwordKey(char[] phrase, byte[] salt) throws GeneralSecurityException {
        PBEKeySpec spec = new PBEKeySpec(phrase, salt, 600_000, 256);
        try { return SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).getEncoded(); }
        finally { spec.clearPassword(); }
    }
}
