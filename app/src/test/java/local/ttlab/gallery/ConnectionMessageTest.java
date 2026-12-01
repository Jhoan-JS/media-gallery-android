package local.ttlab.gallery;

import org.junit.Test;
import java.io.IOException;

import static local.ttlab.gallery.ConnectionMessage.Reason.*;
import static org.junit.Assert.*;

public final class ConnectionMessageTest {
    @Test public void telegramLoginAndConsentAreDistinctFromTransientFailure() {
        assertEquals(TELEGRAM_LOGIN, ConnectionMessage.classify(new SecurityException("E_TELEGRAM_LOGIN_REQUIRED"), "telegram"));
        assertEquals(TELEGRAM_CONSENT, ConnectionMessage.classify(new SecurityException("E_TELEGRAM_CONSENT_REQUIRED"), "telegram"));
        assertEquals(TELEGRAM_RETRY, ConnectionMessage.classify(new IOException("E_CONNECTOR_UNAVAILABLE"), "telegram"));
    }

    @Test public void telegramRateLimitKeepsWaitAndUsesStableStoredError() {
        IOException failure = new IOException("read", new IllegalStateException("E_TELEGRAM_FLOOD_WAIT_120"));
        assertEquals(TELEGRAM_WAIT, ConnectionMessage.classify(failure, "telegram"));
        assertEquals(120, ConnectionMessage.telegramWaitSeconds(failure));
        assertEquals("connection:TELEGRAM_WAIT:120", ConnectionMessage.store(failure, "telegram"));
    }

    @Test public void telegramMediaAndAccountChangesStayDistinct() {
        assertEquals(TELEGRAM_CHANGED, ConnectionMessage.classify(new IOException("E_MEDIA_CHANGED"), "telegram"));
        assertEquals(TELEGRAM_ACCOUNT, ConnectionMessage.classify(new SecurityException("E_SOURCE_ACCOUNT_CHANGED"), "telegram"));
    }

    @Test public void tatoConsentIsNotRequestedForSelectionLogoutOrNetworkFailures() {
        assertEquals(TATO_SELECT, ConnectionMessage.classify(new SecurityException("E_ACCOUNT_SELECTION"), "tato"));
        assertEquals(TATO_LOGIN, ConnectionMessage.classify(new SecurityException("E_LOGGED_OUT"), "tato"));
        assertEquals(TATO_RETRY, ConnectionMessage.classify(new IOException("E_CONNECTOR_UNAVAILABLE"), "tato"));
    }

    @Test public void tatoConsentAndLegacyAccountErrorsStillWork() {
        assertEquals(TATO_CONSENT, ConnectionMessage.classify(new IOException("read", new SecurityException("E_TATO_CONSENT_REQUIRED")), "tato"));
        assertEquals(TATO_CONSENT, ConnectionMessage.classify(new SecurityException("E_TATO_BINDING"), "tato"));
        assertEquals(TATO_ACCOUNT, ConnectionMessage.classify(new SecurityException("Esta biblioteca pertenece a otra cuenta."), "tato"));
    }

    @Test public void storedErrorDoesNotContainUntrustedExceptionText() {
        assertEquals("connection:TATO_RETRY", ConnectionMessage.store(new IOException("private diagnostic"), "tato"));
    }
}
