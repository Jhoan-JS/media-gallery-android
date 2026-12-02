package local.ttlab.gallery;

import java.nio.charset.StandardCharsets;
import java.text.Normalizer;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Locale;
import java.util.Set;

/** A bounded, source-specific profile. The caller stores it in the Gallery vault. */
final class OfficialFeed {
    private static final int LIMIT = 64;
    private static final Set<String> COMMON = Set.of("the", "and", "with", "from", "video", "this",
            "that", "para", "con", "una", "los", "las", "del", "por", "que", "como");
    private final LinkedHashMap<String, Integer> interests = new LinkedHashMap<>();
    boolean enabled;

    static OfficialFeed decode(byte[] bytes) {
        OfficialFeed profile = new OfficialFeed();
        if (bytes == null || bytes.length > 8192) return profile;
        String[] lines = new String(bytes, StandardCharsets.UTF_8).split("\n");
        if (lines.length == 0 || (!"on".equals(lines[0]) && !"off".equals(lines[0]))) return profile;
        profile.enabled = "on".equals(lines[0]);
        for (int i = 1; i < lines.length && profile.interests.size() < LIMIT; i++) {
            String[] entry = lines[i].split("\t", 2);
            if (entry.length == 2 && entry[0].matches("[a-z0-9\\p{L}]{3,32}") && entry[1].matches("[1-8]")) {
                profile.interests.put(entry[0], Integer.parseInt(entry[1]));
            }
        }
        return profile;
    }

    byte[] encode() {
        StringBuilder result = new StringBuilder(enabled ? "on\n" : "off\n");
        interests.forEach((word, weight) -> result.append(word).append('\t').append(weight).append('\n'));
        return result.toString().getBytes(StandardCharsets.UTF_8);
    }

    void learn(String text, int strength) {
        if (!enabled) return;
        for (String word : words(text)) {
            Integer current = interests.remove(word);
            interests.put(word, Math.min(8, strength + (current == null ? 0 : current)));
            if (interests.size() > LIMIT) interests.remove(interests.keySet().iterator().next());
        }
    }

    int score(String title, String topics) {
        int total = 0;
        Set<String> tags = words(topics);
        for (String tag : tags) total += 2 * interests.getOrDefault(tag, 0);
        for (String word : words(title)) if (!tags.contains(word)) total += interests.getOrDefault(word, 0);
        return total;
    }

    private static Set<String> words(String text) {
        String normalized = Normalizer.normalize(text.toLowerCase(Locale.ROOT), Normalizer.Form.NFD)
                .replaceAll("\\p{M}+", "");
        Set<String> result = new LinkedHashSet<>();
        for (String word : normalized.split("[^\\p{L}\\p{N}]+")) {
            if (word.length() >= 3 && word.length() <= 32 && !COMMON.contains(word)) result.add(word);
            if (result.size() == 12) break;
        }
        return result;
    }
}
