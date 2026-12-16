package local.ttlab.gallery;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class OfficialLibraryTest {
    @Test public void restartClearsOnlyTheSelectedCheckpointEvenBeforeTheNextProgressEvent() throws Exception {
        OfficialLibrary videos = new OfficialLibrary();
        videos.record("a", 20000, 60000);
        videos.record("b", 25000, 60000);
        videos.restart("a");
        OfficialLibrary restored = OfficialLibrary.decodeChecked(videos.encode());
        assertNull(restored.checkpoint("a"));
        assertEquals(25000, restored.resume("b", 60000));
    }

    @Test public void portableDecoderRejectsTruncatedAndTrailingBytes() throws Exception {
        byte[] data = new OfficialLibrary().encode();
        for (int length : new int[]{data.length - 1, data.length + 1}) {
            org.junit.Assert.assertThrows(java.io.IOException.class, () ->
                    OfficialLibrary.decodeChecked(java.util.Arrays.copyOf(data, length)));
        }
    }

    @Test public void preservesVersionOneProgressAndStoresTheIdentityOfAnAlbumClip() throws Exception {
        java.io.ByteArrayOutputStream bytes = new java.io.ByteArrayOutputStream();
        try (java.io.DataOutputStream out = new java.io.DataOutputStream(bytes)) {
            out.writeByte(1);
            out.writeBoolean(false);
            out.writeShort(0);
            out.writeShort(1);
            out.writeUTF("clipA");
            out.writeInt(20_000);
            out.writeInt(60_000);
        }
        OfficialLibrary library = OfficialLibrary.decode(bytes.toByteArray());
        assertEquals(20_000, library.resume("clipA", 60_000));
        library.record("albumB", 30_000, 80_000, "clipB_2");
        OfficialLibrary restored = OfficialLibrary.decode(library.encode());
        assertEquals("clipB_2", restored.checkpoint("albumB").media);
        assertEquals(30_000, restored.checkpoint("albumB").position);
    }

    @Test public void restoresFiltersAndViewportAfterReopening() throws Exception {
        OfficialLibrary library = new OfficialLibrary();
        library.place = new OfficialLibrary.Place("matemáticas", "newest", 2, 4, "fixture_18", 17, -24, 4);
        OfficialLibrary.Place restored = OfficialLibrary.decode(library.encode()).place;
        assertEquals("matemáticas", restored.term);
        assertEquals("newest", restored.order);
        assertEquals(2, restored.durationFilter);
        assertEquals(4, restored.category);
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

    @Test public void desktopNavigationKeepsItsOwnProgressAndUsesSharedSavedVideos() throws Exception {
        OfficialLibrary phone = new OfficialLibrary();
        phone.save(new OfficialLibrary.Video("clipA", "A", 600, ""));
        phone.record("clipA", 38_000, 600_000);
        phone.place = new OfficialLibrary.Place("phone", "newest", 0, 0, "clipA", 17, -24, 4);

        OfficialLibrary desktop = new OfficialLibrary();
        desktop.replaceSavedFrom(phone);
        desktop.record("clipA", 75_000, 600_000);
        desktop.place = new OfficialLibrary.Place("desktop", "relevance", 0, 0, "clipA", 2, -2, 1);
        byte[] navigation = desktop.encode(false);

        phone.saved.remove("clipA");
        phone.save(new OfficialLibrary.Video("clipB", "B", 35, ""));
        OfficialLibrary restored = OfficialLibrary.decodeChecked(navigation);
        assertTrue(restored.saved.isEmpty());
        restored.replaceSavedFrom(OfficialLibrary.decodeChecked(phone.encode()));
        assertEquals(phone.saved.keySet(), restored.saved.keySet());
        assertEquals(75_000, restored.resume("clipA", 600_000));
        assertEquals("desktop", restored.place.term);
        assertEquals(38_000, phone.resume("clipA", 600_000));
        assertEquals("phone", phone.place.term);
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
