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
    private static final String KEY = "official-library";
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
            this.category = Math.max(0, Math.min(3, category));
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

    private static final class Progress {
        final int position, duration;
        Progress(int position, int duration) { this.position = position; this.duration = duration; }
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
        if (!validId(id) || duration <= 0 || duration > MAX_DURATION_MS || position < 0 || position > duration) return;
        progress.remove(id);
        if (position < 5000 || position >= duration - 2000) return;
        progress.put(id, new Progress(position, duration));
        if (progress.size() > LIMIT) progress.remove(progress.keySet().iterator().next());
    }

    static OfficialLibrary read(Vault vault) throws Exception {
        byte[] encoded = vault.secret(KEY);
        try { return decode(encoded); }
        finally { if (encoded != null) Arrays.fill(encoded, (byte) 0); }
    }

    void write(Vault vault) throws Exception {
        byte[] encoded = encode();
        try { vault.secret(KEY, encoded); }
        finally { Arrays.fill(encoded, (byte) 0); }
    }

    byte[] encode() throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (DataOutputStream out = new DataOutputStream(bytes)) {
            out.writeByte(1);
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
            out.writeShort(saved.size());
            for (Video video : saved.values()) {
                out.writeUTF(video.id);
                out.writeUTF(video.title);
                out.writeInt(video.seconds);
            }
            out.writeShort(progress.size());
            for (java.util.Map.Entry<String, Progress> row : progress.entrySet()) {
                out.writeUTF(row.getKey());
                out.writeInt(row.getValue().position);
                out.writeInt(row.getValue().duration);
            }
        }
        return bytes.toByteArray();
    }

    static OfficialLibrary decode(byte[] bytes) {
        OfficialLibrary library = new OfficialLibrary();
        if (bytes == null || bytes.length > 256 * 1024) return library;
        try (DataInputStream in = new DataInputStream(new ByteArrayInputStream(bytes))) {
            if (in.readUnsignedByte() != 1) return library;
            if (in.readBoolean()) {
                library.place = new Place(in.readUTF(), in.readUTF(), in.readUnsignedByte(), in.readUnsignedByte(),
                        in.readUTF(), in.readUnsignedShort(), in.readShort(), in.readUnsignedByte());
            }
            int saved = in.readUnsignedShort();
            if (saved > LIMIT) return new OfficialLibrary();
            for (int i = 0; i < saved; i++) library.save(new Video(in.readUTF(), in.readUTF(), in.readInt(), ""));
            int tracked = in.readUnsignedShort();
            if (tracked > LIMIT) return new OfficialLibrary();
            for (int i = 0; i < tracked; i++) library.record(in.readUTF(), in.readInt(), in.readInt());
            return library;
        } catch (IOException malformed) {
            return new OfficialLibrary();
        }
    }
}
