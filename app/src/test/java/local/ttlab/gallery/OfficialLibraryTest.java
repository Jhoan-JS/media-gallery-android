package local.ttlab.gallery;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class OfficialLibraryTest {
    @Test public void restoresFiltersAndViewportAfterReopening() throws Exception {
        OfficialLibrary library = new OfficialLibrary();
        library.place = new OfficialLibrary.Place("matemáticas", "newest", 2, 3, "fixture_18", 17, -24, 4);
        OfficialLibrary.Place restored = OfficialLibrary.decode(library.encode()).place;
        assertEquals("matemáticas", restored.term);
        assertEquals("newest", restored.order);
        assertEquals(2, restored.durationFilter);
        assertEquals(3, restored.category);
        assertEquals("fixture_18", restored.anchor);
        assertEquals(17, restored.index);
        assertEquals(-24, restored.offset);
        assertEquals(4, restored.page);
    }

    @Test public void savedReferencesAndProgressAreIndependent() throws Exception {
        OfficialLibrary library = new OfficialLibrary();
        OfficialLibrary.Video saved = new OfficialLibrary.Video("clipA", "A", 600, "math");
        assertTrue(library.save(saved));
        assertTrue(library.save(saved));
        library.record("clipA", 38_000, 600_000);
        OfficialLibrary restored = OfficialLibrary.decode(library.encode());
        assertEquals(1, restored.saved.size());
        assertEquals("A", restored.saved.get("clipA").title);
        assertEquals(38_000, restored.resume("clipA", 600_000));
        restored.saved.remove("clipA");
        assertEquals(38_000, restored.resume("clipA", 600_000));
        restored.record("clipA", 600_000, 600_000);
        assertEquals(0, restored.resume("clipA", 600_000));
    }

    @Test public void rejectsInvalidAndTruncatedState() throws Exception {
        OfficialLibrary library = new OfficialLibrary();
        assertFalse(library.save(new OfficialLibrary.Video("../other", "X", 30, "")));
        library.record("fixture_1", 15_000, 24_000);
        library.record("fixture_1", -1, 24_000);
        assertEquals(15_000, library.resume("fixture_1", 24_000));
        assertEquals(0, library.resume("fixture_1", 27_000));
        assertNull(OfficialLibrary.decode(new byte[] {1, 1}).place);
    }
}
