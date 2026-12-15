package local.ttlab.gallery;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.file.Files;
import java.util.concurrent.atomic.AtomicBoolean;

import static org.junit.Assert.*;

public final class SafBackupExportTest {
    @Rule public final TemporaryFolder folder = new TemporaryFolder();
    private final char[] phrase = "a synthetic test passphrase".toCharArray();

    @Test public void completesAndClosesAuthenticatedArchiveBeforePublishing() throws IOException {
        Fixture destination = new Fixture();
        byte[] sample = {10, 20, 30};
        SafBackupExport.write("My backup.partial", destination, () -> {}, output ->
                BackupArchive.write(output, phrase, writer -> writer.put("example", sample)));

        assertFalse(destination.draft.exists());
        assertEquals("My backup.ttbackup", destination.published.getName());
        try (java.io.InputStream input = Files.newInputStream(destination.published.toPath())) {
            BackupArchive.read(input, phrase, (name, bytes) -> {
                assertEquals("example", name);
                assertArrayEquals(sample, bytes);
            });
        }
    }

    @Test public void cancellationAbortsAWriteWithoutPublishingADraft() throws IOException {
        Fixture destination = new Fixture();
        AtomicBoolean cancelled = new AtomicBoolean();
        assertThrows(IOException.class, () -> SafBackupExport.write("copy.partial", destination, () -> {
            if (cancelled.get()) throw new IOException("cancelled");
        }, output -> {
            output.write(new byte[]{1});
            cancelled.set(true);
            output.write(new byte[]{2});
        }));
        assertArrayEquals(new byte[]{1}, Files.readAllBytes(destination.draft.toPath()));
        assertNull(destination.published);
    }

    @Test public void cancellationAtPublicationLeavesOnlyTheDraft() throws IOException {
        Fixture destination = new Fixture();
        assertThrows(IOException.class, () -> SafBackupExport.write("copy.partial", destination, () -> {
            if (destination.stream != null && !destination.stream.getFD().valid()) {
                throw new IOException("cancelled before publication");
            }
        }, output -> output.write(1)));
        assertTrue(destination.draft.exists());
        assertNull(destination.published);
    }

    @Test public void archiveFailureLeavesAnUnreadableDraft() throws IOException {
        Fixture destination = new Fixture();
        assertThrows(IOException.class, () -> SafBackupExport.write("copy.partial", destination, () -> {}, output ->
                BackupArchive.write(output, phrase, writer -> {
                    writer.put("entry", new byte[]{3});
                    throw new IOException("disk full");
                })));
        assertNull(destination.published);
        try (java.io.InputStream input = Files.newInputStream(destination.draft.toPath())) {
            assertThrows(IOException.class, () -> BackupArchive.read(input, phrase, (name, bytes) -> {}));
        }
    }

    @Test public void occupiedDraftRemainsUnchanged() throws IOException {
        Fixture destination = new Fixture();
        byte[] priorContents = {10, 11};
        Files.write(destination.draft.toPath(), priorContents);
        assertThrows(SafBackupExport.InvalidDestination.class, () ->
                SafBackupExport.write("copy.partial", destination, () -> {}, output -> fail("write to existing file")));
        assertArrayEquals(priorContents, Files.readAllBytes(destination.draft.toPath()));
        assertNull(destination.published);
    }

    @Test public void providerRefusalPreservesTheOriginalBackupAndTheDraft() throws IOException {
        Fixture destination = new Fixture();
        File existing = folder.newFile("copy.ttbackup");
        Files.write(existing.toPath(), new byte[]{5});
        assertThrows(SafBackupExport.PublishFailed.class, () ->
                SafBackupExport.write("copy.partial", destination, () -> {}, output -> output.write(7)));
        assertArrayEquals(new byte[]{5}, Files.readAllBytes(existing.toPath()));
        assertArrayEquals(new byte[]{7}, Files.readAllBytes(destination.draft.toPath()));
        assertNull(destination.published);
    }

    @Test public void requiresADraftNameAndSupportsNamesEditedInThePicker() throws IOException {
        assertEquals("Edited name.ttbackup", SafBackupExport.publishedName("Edited name.partial"));
        assertEquals("copy (1).ttbackup", SafBackupExport.publishedName("copy (1).partial"));
        assertEquals("copy.ttbackup", SafBackupExport.publishedName("copy.ttbackup.partial"));
        assertThrows(SafBackupExport.InvalidDestination.class, () -> SafBackupExport.publishedName("copy.ttbackup"));
        assertThrows(SafBackupExport.InvalidDestination.class, () -> SafBackupExport.publishedName(".partial"));
        assertThrows(SafBackupExport.InvalidDestination.class, () -> SafBackupExport.publishedName("../copy.partial"));
    }

    private final class Fixture implements SafBackupExport.Destination {
        private final File draft;
        private FileOutputStream stream;
        private File published;

        Fixture() throws IOException {
            draft = folder.newFile("backup.partial");
        }

        @Override public FileOutputStream open() throws IOException {
            stream = new FileOutputStream(draft, true);
            return stream;
        }

        @Override public void publish(String name) throws IOException {
            assertFalse("file still open during publication", stream.getFD().valid());
            File fin = new File(folder.getRoot(), name);
            Files.move(draft.toPath(), fin.toPath());
            published = fin;
        }
    }
}
