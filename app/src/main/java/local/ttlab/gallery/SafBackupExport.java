package local.ttlab.gallery;

import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructStat;

import java.io.FileOutputStream;
import java.io.FilterOutputStream;
import java.io.IOException;
import java.io.OutputStream;

/** Publishes the final name only after the authenticated archive is written and synced. */
final class SafBackupExport {
    static final String DRAFT_SUFFIX = ".partial";
    private static final String BACKUP_SUFFIX = ".ttbackup";

    @FunctionalInterface
    interface Check { void run() throws IOException; }

    @FunctionalInterface
    interface Contents { void write(OutputStream output) throws IOException; }

    interface Destination {
        /** Open a regular file for writing without truncating it. */
        FileOutputStream open() throws IOException;
        void publish(String name) throws IOException;
    }

    static final class InvalidDestination extends IOException {
        InvalidDestination() { super("Expected a new, empty and renameable backup document"); }
    }

    static final class PublishFailed extends IOException {
        PublishFailed(Exception cause) { super("Could not publish the completed backup", cause); }
    }

    private SafBackupExport() {}

    static void write(ContentResolver resolver, Uri uri, Check check, Contents contents) throws IOException {
        check.run();
        final String draftName;
        try (Cursor cursor = resolver.query(uri,
                new String[]{Document.COLUMN_DISPLAY_NAME, Document.COLUMN_FLAGS}, null, null, null)) {
            if (cursor == null || !cursor.moveToFirst()
                    || (cursor.getInt(1) & Document.FLAG_SUPPORTS_RENAME) == 0) {
                throw new InvalidDestination();
            }
            draftName = cursor.getString(0);
        }
        write(draftName, new Destination() {
            @Override public FileOutputStream open() throws IOException {
                return openDocument(resolver, uri);
            }

            @Override public void publish(String name) throws IOException {
                if (DocumentsContract.renameDocument(resolver, uri, name) == null) {
                    throw new IOException("Document provider did not rename the backup");
                }
            }
        }, check, contents);
    }

    static void write(String draftName, Destination destination, Check check, Contents contents) throws IOException {
        String publishedName = publishedName(draftName);
        check.run();
        try (FileOutputStream target = destination.open()) {
            if (target.getChannel().size() != 0) throw new InvalidDestination();
            contents.write(new FilterOutputStream(target) {
                @Override public void write(int value) throws IOException {
                    check.run();
                    out.write(value);
                }

                @Override public void write(byte[] bytes, int offset, int length) throws IOException {
                    check.run();
                    out.write(bytes, offset, length);
                }
            });
            check.run();
            target.getFD().sync();
        }
        check.run();
        try {
            destination.publish(publishedName);
        } catch (IOException | RuntimeException failure) {
            throw new PublishFailed(failure);
        }
    }

    static String publishedName(String draftName) throws InvalidDestination {
        if (draftName == null || !draftName.endsWith(DRAFT_SUFFIX)
                || draftName.indexOf('/') >= 0 || draftName.indexOf('\\') >= 0) {
            throw new InvalidDestination();
        }
        String name = draftName.substring(0, draftName.length() - DRAFT_SUFFIX.length()).trim();
        if (name.isEmpty() || name.equals(".") || name.equals("..") || name.equals(BACKUP_SUFFIX)) {
            throw new InvalidDestination();
        }
        return name.endsWith(BACKUP_SUFFIX) ? name : name + BACKUP_SUFFIX;
    }

    private static FileOutputStream openDocument(ContentResolver resolver, Uri uri) throws IOException {
        // Only Gallery's allowlisted local providers reach this point. Open without truncating.
        ParcelFileDescriptor file = resolver.openFileDescriptor(uri, "rw");
        if (file == null) throw new InvalidDestination();
        boolean opened = false;
        try {
            StructStat stat = Os.fstat(file.getFileDescriptor());
            if (!OsConstants.S_ISREG(stat.st_mode)) throw new InvalidDestination();
            FileOutputStream output = new ParcelFileDescriptor.AutoCloseOutputStream(file);
            opened = true;
            return output;
        } catch (ErrnoException failure) {
            throw new IOException("Could not verify the backup document", failure);
        } finally {
            if (!opened) file.close();
        }
    }
}
