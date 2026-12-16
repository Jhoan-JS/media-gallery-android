package local.ttlab.web;

import android.os.IBinder;
import java.io.IOException;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.Test;

import static org.junit.Assert.*;

public class WebSettingsTest {
    private final WebSettings settings = new WebSettings(null, WebSite.GELBOORU, null,
            new WebSettings.Config("1", "testing-only", "account", true));

    @Test public void ownerDeathReleasesItsSlotAndRevokesOnlyItsNetwork() throws Exception {
        Owner mobile = new Owner(), desktop = new Owner(), replacement = new Owner();
        AtomicInteger closed = new AtomicInteger();
        assertTrue(settings.startLive("mobile", mobile.binder, closed::incrementAndGet));
        assertTrue(settings.startLive("desktop", desktop.binder, closed::incrementAndGet));
        assertFalse(settings.startLive("third", replacement.binder, closed::incrementAndGet));
        WebSettings.Access old = settings.access("account", "mobile");
        WebSettings.Access other = settings.access("account", "desktop");
        assertNotSame(old.network, other.network);

        mobile.die();

        assertEquals(1, closed.get());
        assertThrows(SecurityException.class, () -> settings.access("account", "mobile"));
        assertThrows(IOException.class, () -> old.network.current(old.generation));
        other.network.current(other.generation);
        assertSame(other.network, settings.access("account", "desktop").network);
        assertTrue(settings.startLive("replacement", replacement.binder, closed::incrementAndGet));
        assertTrue(settings.endLive("desktop"));
        assertTrue(desktop.recipients.isEmpty());
        assertEquals(2, closed.get());
    }

    @Test public void modernOwnersReplaceAnUntrackedLegacySlot() {
        Owner mobile = new Owner(), desktop = new Owner();
        AtomicInteger closed = new AtomicInteger();
        assertTrue(settings.startLive("legacy", null, closed::incrementAndGet));
        assertTrue(settings.startLive("legacy-replacement", null, closed::incrementAndGet));
        assertEquals(1, closed.get());
        assertTrue(settings.startLive("mobile", mobile.binder, closed::incrementAndGet));
        assertEquals(2, closed.get());
        assertTrue(settings.startLive("desktop", desktop.binder, closed::incrementAndGet));
    }

    private static final class Owner {
        final List<IBinder.DeathRecipient> recipients = new ArrayList<>();
        final IBinder binder = (IBinder) Proxy.newProxyInstance(IBinder.class.getClassLoader(),
                new Class<?>[]{IBinder.class}, (instance, method, args) -> {
                    switch (method.getName()) {
                        case "linkToDeath":
                            recipients.add((IBinder.DeathRecipient) args[0]);
                            return null;
                        case "unlinkToDeath":
                            return recipients.remove(args[0]);
                        default:
                            throw new UnsupportedOperationException(method.getName());
                    }
                });

        void die() {
            for (IBinder.DeathRecipient recipient : List.copyOf(recipients)) recipient.binderDied();
        }
    }
}
