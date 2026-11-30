package local.ttlab.gallery;

import org.junit.Test;
import javax.crypto.AEADBadTagException;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import static org.junit.Assert.*;

public final class StrictBiometricTest {
    @Test public void biometricRecordCannotOpenADifferentVaultEnvelope() throws Exception {
        SecretKey keystoreFixture = KeyGenerator.getInstance("AES").generateKey();
        byte[] binding = StrictCrypto.random(32);
        byte[] vaultKey = StrictCrypto.random(32);
        Cipher seal = Cipher.getInstance("AES/GCM/NoPadding");
        seal.init(Cipher.ENCRYPT_MODE,keystoreFixture);
        StrictBiometric.bind(seal,binding);
        byte[] record = seal.doFinal(vaultKey);

        Cipher same = Cipher.getInstance("AES/GCM/NoPadding");
        same.init(Cipher.DECRYPT_MODE,keystoreFixture,new GCMParameterSpec(128,seal.getIV()));
        StrictBiometric.bind(same,binding);
        assertArrayEquals(vaultKey,same.doFinal(record));

        byte[] changed = binding.clone();
        changed[0] ^= 1;
        Cipher different = Cipher.getInstance("AES/GCM/NoPadding");
        different.init(Cipher.DECRYPT_MODE,keystoreFixture,new GCMParameterSpec(128,seal.getIV()));
        StrictBiometric.bind(different,changed);
        assertThrows(AEADBadTagException.class,() -> different.doFinal(record));
    }
}
