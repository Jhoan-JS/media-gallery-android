package local.ttlab.gallery;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.util.Arrays;
import java.util.LinkedHashMap;

/** Encrypted by the caller with the Gallery vault, independently of its chat libraries. */
final class OfficialLibrary {
    static final int MAX_DURATION_MS = 86_400_000;
    private static final int LIMIT = 256;
    final LinkedHashMap<String, Video> saved = new LinkedHashMap<>();
    private final LinkedHashMap<String, Progress> progress = new LinkedHashMap<>();
    Place place;

    static final class Video {
        final String id, title, topics;
        final int seconds;

        Video(String id, String title, int seconds, String topics) {
            this.id = id;
            this.title = title;
            this.seconds = seconds >= 0 && seconds <= MAX_DURATION_MS / 1000 ? seconds : 0;
            this.topics = topics == null ? "" : topics;
        }
    }

    static final class Place {
        final String term, order, anchor;
        final int durationFilter, category, index, offset, page;

        Place(String term, String order, int durationFilter, int category, String anchor, int index, int offset, int page) {
            this.term = term.length() <= 120 ? term : "";
            this.order = "newest".equals(order) ? order : "relevance";
            this.durationFilter = Math.max(0, Math.min(2, durationFilter));
            this.category = Math.max(0, Math.min(4, category));
            this.anchor = validId(anchor) ? anchor : "";
            this.index = Math.max(0, Math.min(1499, index));
            this.offset = Math.max(-4096, Math.min(4096, offset));
            this.page = Math.max(1, Math.min(50, page));
        }

        boolean same(Place other) {
            return other != null && term.equals(other.term) && order.equals(other.order) && anchor.equals(other.anchor)
                    && durationFilter == other.durationFilter && category == other.category && index == other.index
                    && offset == other.offset && page == other.page;
        }
    }

    static final class Progress {
        final int position, duration;
        final String media;
        Progress(int position, int duration, String media) {
            this.position = position;
            this.duration = duration;
            this.media = media;
        }
    }

    static boolean validId(String id) { return id != null && id.matches("[A-Za-z0-9_-]{1,64}"); }

    boolean save(Video video) {
        if (!validId(video.id) || video.title == null || video.title.isEmpty() || video.title.length() > 280) return false;
        if (saved.containsKey(video.id)) return true;
        if (saved.size() >= LIMIT) return false;
        saved.put(video.id, new Video(video.id, video.title, video.seconds, ""));
        return true;
    }

    int resume(String id, int expectedDuration) {
        Progress last = progress.get(id);
        return last != null && expectedDuration > 0 && Math.abs(last.duration - expectedDuration) <= 2000
                && last.position < expectedDuration - 2000 ? last.position : 0;
    }

    void record(String id, int position, int duration) {
        record(id, position, duration, "");
    }

    void restart(String id) { progress.remove(id); }

    Progress checkpoint(String id) { return progress.get(id); }

    void record(String id, int position, int duration, String media) {
        if (!validId(id) || duration <= 0 || duration > MAX_DURATION_MS || position < 0 || position > duration) return;
        progress.remove(id);
        if (position < 5000 || position >= duration - 2000) return;
        progress.put(id, new Progress(position, duration, validId(media) ? media : ""));
        if (progress.size() > LIMIT) progress.remove(progress.keySet().iterator().next());
    }

    static OfficialLibrary read(Vault vault, boolean erome) throws Exception {
        return read(vault, erome, false);
    }

    static OfficialLibrary read(Vault vault, boolean erome, boolean desktop) throws Exception {
        OfficialLibrary shared = readSecret(vault, secretName(erome, false));
        if (!desktop) return shared;
        OfficialLibrary navigation = readSecret(vault, secretName(erome, true));
        navigation.replaceSavedFrom(shared);
        return navigation;
    }

    void replaceSavedFrom(OfficialLibrary shared) {
        if (this == shared) return;
        saved.clear();
        saved.putAll(shared.saved);
    }

    private static OfficialLibrary readSecret(Vault vault, String name) throws Exception {
        byte[] encoded = vault.secret(name);
        try { return decode(encoded); }
        finally { if (encoded != null) Arrays.fill(encoded, (byte) 0); }
    }

    void write(Vault vault, boolean erome) throws Exception {
        write(vault, erome, false);
    }

    void write(Vault vault, boolean erome, boolean desktop) throws Exception {
        byte[] encoded = encode(!desktop);
        try { vault.secret(secretName(erome, desktop), encoded); }
        finally { Arrays.fill(encoded, (byte) 0); }
    }

    private static String secretName(boolean erome, boolean desktop) {
        if (desktop) return erome ? "erome-desktop" : "official-desktop";
        return erome ? "erome-library" : "official-library";
    }

    byte[] encode() throws IOException {
        return encode(true);
    }

    byte[] encode(boolean includeSaved) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (DataOutputStream out = new DataOutputStream(bytes)) {
            out.writeByte(2);
            out.writeBoolean(place != null);
            if (place != null) {
                out.writeUTF(place.term);
                out.writeUTF(place.order);
                out.writeByte(place.durationFilter);
                out.writeByte(place.category);
                out.writeUTF(place.anchor);
                out.writeShort(place.index);
                out.writeShort(place.offset);
                out.writeByte(place.page);
            }
            out.writeShort(includeSaved ? saved.size() : 0);
            if (includeSaved) {
                for (Video video : saved.values()) {
                    out.writeUTF(video.id);
                    out.writeUTF(video.title);
                    out.writeInt(video.seconds);
                }
            }
            out.writeShort(progress.size());
            for (java.util.Map.Entry<String, Progress> row : progress.entrySet()) {
                out.writeUTF(row.getKey());
                out.writeInt(row.getValue().position);
                out.writeInt(row.getValue().duration);
                out.writeUTF(row.getValue().media);
            }
        }
        return bytes.toByteArray();
    }

    static OfficialLibrary decode(byte[] bytes) {
        try { return decodeChecked(bytes); }
        catch (IOException malformed) { return new OfficialLibrary(); }
    }

    static OfficialLibrary decodeChecked(byte[] bytes) throws IOException {
        OfficialLibrary library = new OfficialLibrary();
        if (bytes == null || bytes.length > 256 * 1024) throw new IOException("Invalid library length");
        try (DataInputStream in = new DataInputStream(new ByteArrayInputStream(bytes))) {
            int version = in.readUnsignedByte();
            if (version != 1 && version != 2) throw new IOException("Unknown library format");
            if (in.readBoolean()) {
                library.place = new Place(in.readUTF(), in.readUTF(), in.readUnsignedByte(), in.readUnsignedByte(),
                        in.readUTF(), in.readUnsignedShort(), in.readShort(), in.readUnsignedByte());
            }
            int saved = in.readUnsignedShort();
            if (saved > LIMIT) throw new IOException("Invalid video count");
            for (int i = 0; i < saved; i++) library.save(new Video(in.readUTF(), in.readUTF(), in.readInt(), ""));
            int tracked = in.readUnsignedShort();
            if (tracked > LIMIT) throw new IOException("Invalid progress count");
            for (int i = 0; i < tracked; i++) {
                String id = in.readUTF();
                int position = in.readInt(), duration = in.readInt();
                library.record(id, position, duration, version == 2 ? in.readUTF() : "");
            }
            if (library.saved.size() != saved || library.progress.size() != tracked || in.read() != -1)
                throw new IOException("Invalid saved video records");
            return library;
        }
    }
}
