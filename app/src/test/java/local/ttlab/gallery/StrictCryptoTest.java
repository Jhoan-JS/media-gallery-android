package local.ttlab.gallery;

import org.junit.Test;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Arrays;

import static org.junit.Assert.*;

public class StrictCryptoTest {
    @Test public void aCopiedRecordNeedsItsKeyAndAuthenticatesItsFile() throws Exception {
        byte[] key = StrictCrypto.random(32);
        byte[] media = "synthetic gallery media".getBytes(StandardCharsets.US_ASCII);
        String label = "vault-local/media";
        byte[] copy = StrictCrypto.wrap(key,label,media);

        assertTrue(StrictCrypto.wrapped(copy));
        assertFalse(Arrays.equals(copy,StrictCrypto.wrap(key,label,media)));
        assertArrayEquals(media,StrictCrypto.unwrap(key,label,copy));
        assertThrows(GeneralSecurityException.class,()->StrictCrypto.unwrap(StrictCrypto.random(32),label,copy));
        assertThrows(GeneralSecurityException.class,()->StrictCrypto.unwrap(key,"vault-telegram/media",copy));
        copy[copy.length-1]^=1;
        assertThrows(GeneralSecurityException.class,()->StrictCrypto.unwrap(key,label,copy));
    }

    @Test public void settingsEnvelopeDependsOnThePhraseAndSalt() throws Exception {
        byte[] salt = StrictCrypto.random(16);
        char[] phrase = "unique phrase for a synthetic vault".toCharArray();
        byte[] key = StrictCrypto.passwordKey(phrase,salt);
        byte[] empty = StrictCrypto.random(32);
        byte[] record = StrictCrypto.wrap(key,"session-key",empty);

        assertArrayEquals(empty,StrictCrypto.unwrap(StrictCrypto.passwordKey(phrase,salt),"session-key",record));
        byte[] wrongPhrase = StrictCrypto.passwordKey("different synthetic vault phrase".toCharArray(),salt);
        assertThrows(GeneralSecurityException.class,()->StrictCrypto.unwrap(wrongPhrase,"session-key",record));
        salt[0]^=1;
        byte[] wrongSalt = StrictCrypto.passwordKey(phrase,salt);
        assertThrows(GeneralSecurityException.class,()->StrictCrypto.unwrap(wrongSalt,"session-key",record));
    }
}
