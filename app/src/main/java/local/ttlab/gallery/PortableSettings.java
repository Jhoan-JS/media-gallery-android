package local.ttlab.gallery;

import org.json.JSONObject;
import java.io.DataInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** Whitelist of portable records. Never export session keys, consent or the raw UI state. */
final class PortableSettings {
    private static final int SEARCHES = 1, OFFICIAL = 2, EROME = 4;
    private final String source;
    private int expected, seen;
    private String home = "", searches = "[]";
    private OfficialLibrary official, erome;

    PortableSettings(String source) { this.source = source; }

    static PortableSettings capture(State state) throws Exception {
        PortableSettings records = new PortableSettings(state.key);
        if (SourceId.web(state.key)) {
            records.home = state.preferences.getString("web-home-tags", "");
            records.searches = state.preferences.getString(WebSavedSearches.KEY, "[]");
            records.checkSearches();
            records.seen = SEARCHES;
        } else if ("tato".equals(state.key)) {
            records.official = readLibrary(state.vault, "official-library");
            records.erome = readLibrary(state.vault, "erome-library");
            if (records.official != null) records.seen |= OFFICIAL;
            if (records.erome != null) records.seen |= EROME;
        }
        return records;
    }

    private static OfficialLibrary readLibrary(Vault vault, String name) throws Exception {
        byte[] bytes = vault.secret(name);
        if (bytes == null) return null;
        try { return OfficialLibrary.decodeChecked(bytes); }
        finally { Arrays.fill(bytes, (byte) 0); }
    }

    int flags() { return seen; }

    void write(BackupArchive.Writer writer) throws IOException {
        if ((seen & SEARCHES) != 0) put(writer, "web-searches", GalleryBackup.encode(out -> {
            GalleryBackup.string(out, home);
            GalleryBackup.string(out, searches);
        }));
        if (official != null) put(writer, "official-library", official.encode());
        if (erome != null) put(writer, "erome-library", erome.encode());
    }

    private static void put(BackupArchive.Writer writer, String name, byte[] value) throws IOException {
        try { writer.put(name, value); }
        finally { Arrays.fill(value, (byte) 0); }
    }

    void expect(int flags) throws IOException {
        int allowed = "tato".equals(source) ? OFFICIAL | EROME : SourceId.web(source) ? SEARCHES : 0;
        if ((flags & ~allowed) != 0 || (allowed == SEARCHES && flags != SEARCHES)) throw invalid();
        expected = flags;
    }

    boolean accept(String name, byte[] value) throws Exception {
        int flag;
        switch (name) {
            case "web-searches": flag = SEARCHES; break;
            case "official-library": flag = OFFICIAL; break;
            case "erome-library": flag = EROME; break;
            default: return false;
        }
        if ((expected & flag) == 0 || (seen & flag) != 0) throw invalid();
        seen |= flag;
        if (flag == SEARCHES) {
            DataInputStream input = GalleryBackup.data(value);
            home = GalleryBackup.string(input, 1280);
            searches = GalleryBackup.string(input, 65536);
            GalleryBackup.end(input);
            checkSearches();
        } else if (flag == OFFICIAL) official = OfficialLibrary.decodeChecked(value);
        else erome = OfficialLibrary.decodeChecked(value);
        return true;
    }

    private void checkSearches() throws Exception {
        if (!WebTags.valid(home)) throw invalid();
        WebSavedSearches.validate(searches);
    }

    void install(State state, Vault staged) throws Exception {
        if (seen != expected) throw invalid();
        if (official != null) official.write(staged, false);
        if (erome != null) erome.write(staged, true);
        if (!SourceId.web(source)) return;
        JSONObject ui = new JSONObject(state.preferences.getAll());
        // Preserve the destination's choices on legacy imports and never overwrite conflicting ones.
        merge(ui, WebSavedSearches.KEY, searches, "[]");
        merge(ui, "web-home-tags", home, "");
        byte[] bytes = ui.toString().getBytes(StandardCharsets.UTF_8);
        try {
            if (bytes.length > 65536) throw invalid();
            staged.secret("ui-state", bytes);
        } finally { Arrays.fill(bytes, (byte) 0); }
    }

    private static void merge(JSONObject ui, String key, String value, String empty) throws Exception {
        if (value.equals(empty)) return;
        String current = ui.optString(key, empty);
        if (!current.equals(empty) && !current.equals(value)) throw invalid();
        ui.put(key, value);
    }

    private static IOException invalid() { return new IOException("Datos web incompatibles en el respaldo"); }
}
