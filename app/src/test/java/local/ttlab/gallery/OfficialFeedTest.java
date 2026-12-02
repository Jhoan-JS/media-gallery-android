package local.ttlab.gallery;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class OfficialFeedTest {
    @Test public void learnsOnlyAfterOptInAndKeepsTheRankingAfterReopen() {
        OfficialFeed feed = new OfficialFeed();
        feed.learn("jardinería", 2);
        assertEquals(0, feed.score("Guía de jardinería", ""));
        feed.enabled = true;
        feed.learn("Matemáticas trigonometría", 2);
        feed.learn("trigonometría", 1);
        OfficialFeed restored = OfficialFeed.decode(feed.encode());
        assertTrue(restored.enabled);
        assertTrue(restored.score("Un tutorial", "trigonometria")
                > restored.score("Un tutorial de matemáticas", ""));
        assertEquals(0, restored.score("Guía de jardinería", ""));
    }

    @Test public void ignoresMalformedPreferences() {
        assertFalse(OfficialFeed.decode(new byte[]{'\n'}).enabled);
        assertEquals(0, OfficialFeed.decode("off\naudio\t-1".getBytes()).score("Audio", ""));
    }
}
