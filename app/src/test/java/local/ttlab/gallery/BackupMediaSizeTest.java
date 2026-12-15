package local.ttlab.gallery;

import java.io.IOException;
import org.junit.Test;
import static org.junit.Assert.*;

public final class BackupMediaSizeTest {
    @Test public void telegramRetainsLongSizesThroughFourGibibytes()throws Exception {
        GalleryBackup.checkMediaSize("telegram",1L+Integer.MAX_VALUE);
        GalleryBackup.checkMediaSize("telegram",4L*1024*1024*1024);
        rejects("telegram",4L*1024*1024*1024+1);
        rejects("telegram",0);
        rejects("telegram",-1);
    }
    @Test public void tatoRetainsItsLegacyLimit()throws Exception {
        GalleryBackup.checkMediaSize("tato",Integer.MAX_VALUE);
        rejects("tato",1L+Integer.MAX_VALUE);
    }
    @Test public void onlyWebCatalogReferencesAllowUnknownLengths() throws Exception {
        String revision = "a".repeat(64);
        GalleryBackup.checkItem(WebSource.KEY, 1, 0, revision, false);
        assertThrows(IOException.class, () -> GalleryBackup.checkItem(WebSource.KEY, 2, 0, revision, false));
        assertThrows(IOException.class, () -> GalleryBackup.checkItem(WebSource.KEY, 1, 0, revision, true));
        assertThrows(IOException.class, () -> GalleryBackup.checkItem(WebSource.KEY, 1, 0, "unknown", false));
        for (String key : new String[]{"local", "tato", "telegram"})
            assertThrows(IOException.class, () -> GalleryBackup.checkItem(key, 1, 0, revision, false));
    }

    @Test public void portableRecordsAreBoundToTheRightSourceAndFormat() throws Exception {
        PortableSettings web = new PortableSettings(WebSource.KEY);
        assertThrows(IOException.class, () -> web.expect(0));
        assertThrows(IOException.class, () -> web.expect(2));
        assertThrows(IOException.class, () -> web.accept("web-searches", new byte[0]));
        assertThrows(IOException.class, () -> new PortableSettings("local").expect(1));
        PortableSettings tato = new PortableSettings("tato");
        tato.expect(2);
        byte[] data = new OfficialLibrary().encode();
        assertTrue(tato.accept("official-library", data));
        assertThrows(IOException.class, () -> tato.accept("official-library", data));
        assertThrows(IOException.class, () -> tato.accept("erome-library", data));
    }

    private static void rejects(String source,long size)throws Exception {try{GalleryBackup.checkMediaSize(source,size);fail("invalid backup size accepted");}catch(IOException expected){}}
}
