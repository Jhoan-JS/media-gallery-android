package local.ttlab.official;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class OfficialCatalogueProviderTest {
    @Test public void acceptsOnlyOpaqueVideoIds() {
        assertTrue(OfficialCatalogueProvider.videoId("video-a_0"));
        assertFalse(OfficialCatalogueProvider.videoId("../video"));
        assertFalse(OfficialCatalogueProvider.videoId("test?url=other"));
        assertFalse(OfficialCatalogueProvider.videoId(null));
        assertFalse(OfficialCatalogueProvider.videoId("a".repeat(65)));
    }

    @Test public void parsesBoundedVideoDurations() {
        assertEquals(92, OfficialCatalogueProvider.duration("92"));
        assertEquals(605, OfficialCatalogueProvider.duration("10:05"));
        assertEquals(3723, OfficialCatalogueProvider.duration("1:02:03"));
        assertEquals(0, OfficialCatalogueProvider.duration("99999:59:59"));
        assertEquals(0, OfficialCatalogueProvider.duration("tomorrow"));
    }

    @Test public void respectsTheProviderTransLabelEvenInTheStraightSegment() {
        assertEquals("transgender", OfficialCatalogueProvider.catalogueCategory("straight", true, true));
        assertEquals("transgender", OfficialCatalogueProvider.catalogueCategory("transgender", false, false));
        assertEquals("straight", OfficialCatalogueProvider.catalogueCategory("straight", false, false));
        assertEquals("gay", OfficialCatalogueProvider.catalogueCategory("GAY", false, false));
        assertEquals("gay", OfficialCatalogueProvider.catalogueCategory("straight", false, true));
    }

    @Test public void aShortPageDoesNotEndPagination() {
        assertTrue(OfficialCatalogueProvider.hasNextPage(6, 1));
        assertFalse(OfficialCatalogueProvider.hasNextPage(0, 2));
        assertFalse(OfficialCatalogueProvider.hasNextPage(30, 50));
        assertTrue(OfficialCatalogueProvider.endOfCatalogue("2001"));
        assertFalse(OfficialCatalogueProvider.endOfCatalogue("2002"));
    }
}
