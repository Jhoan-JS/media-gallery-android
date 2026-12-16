package local.ttlab.gallery;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotEquals;

import org.junit.Test;

public class DesktopNavigationTest {
    @Test public void desktopAndPhoneUseIndependentKeys() {
        for (String key : new String[]{"channel", "query", "sort", "web-filter-site-order",
                "0:0:0:0:0:0:0:false:0:0:0:0:0:0:4:cats"}) {
            assertEquals(key, DesktopNavigation.key(false, key));
            assertNotEquals(key, DesktopNavigation.key(true, key));
        }
    }

    @Test public void desktopKeyRetainsFilterIdentity() {
        assertNotEquals(DesktopNavigation.key(true, "0:0:0:0:0:0:0:false:0:0:0:0:0:0:0:"),
                DesktopNavigation.key(true, "0:0:0:0:1:0:0:false:0:0:0:0:0:0:0:"));
    }
}
