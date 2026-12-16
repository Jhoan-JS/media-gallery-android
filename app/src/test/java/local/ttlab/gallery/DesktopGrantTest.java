package local.ttlab.gallery;

import org.junit.Test;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

public final class DesktopGrantTest {
    @Test public void permissionBelongsToOneSessionAndDisplayAcrossSupportedLibraries() {
        DesktopGrant grant = new DesktopGrant("approved", "tato", 8, 1200);

        assertTrue(grant.allows("approved", "tato", 8, 1199));
        assertFalse(grant.allows(null, "tato", 8, 1199));
        assertFalse(grant.allows("other", "tato", 8, 1199));
        assertTrue(grant.allows("approved", "telegram", 8, 1199));
        assertTrue(grant.allows("approved", WebSource.KEY, 8, 1199));
        assertTrue(grant.allows("approved", WebSource.GELBOORU, 8, 1199));
        assertFalse(grant.allows("approved", "unknown", 8, 1199));
        assertFalse(grant.allows("approved", "tato", 0, 1199));
        assertFalse(grant.allows("approved", "tato", 9, 1199));
    }

    @Test public void expiryAndUnsupportedSourcesStayProtected() {
        DesktopGrant grant = new DesktopGrant("approved", "local", 3, 1200);

        assertFalse(grant.allows("approved", "local", 3, 1200));
        assertFalse(new DesktopGrant("approved", "gelbooru", 3, 1200)
                .allows("approved", "gelbooru", 3, 1199));
        assertFalse(new DesktopGrant("approved", "local", 0, 1200)
                .allows("approved", "local", 0, 1199));
        assertTrue(DesktopGrant.supportsSource("telegram"));
    }
}
