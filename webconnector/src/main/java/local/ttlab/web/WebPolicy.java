package local.ttlab.web;

import java.io.IOException;
import java.net.URI;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

final class WebPolicy {
    static final int PAGE_SIZE = 30;
    static final int MAX_PAGES = 40;
    static final int RANGE = 4 * 131072;
    static final int THUMB = 131072;
    static final long MAX_MEDIA = 4L * 1024 * 1024 * 1024;
    private static final Pattern CONTENT_RANGE = Pattern.compile("bytes ([0-9]+)-([0-9]+)/([0-9]+)");
    private static final Pattern RATING = Pattern.compile("rating:(general|sensitive|questionable|explicit)");
    private static final Pattern ORDER = Pattern.compile("sort:(id:asc|score:desc|updated:desc)");

    static String bindAccount(WebSite site, String user, String expected) throws Exception {
        String account = WebNetwork.digest(site.id + ":" + user);
        if (expected != null && !expected.equals(account)) throw new IllegalArgumentException("E_WEB_ACCOUNT");
        return account;
    }

    static URI media(WebSite site, String address) {
        if (address.length() > 2048) throw new IllegalArgumentException("E_WEB_MEDIA_URL");
        URI uri = URI.create(address);
        if (!"https".equals(uri.getScheme()) || uri.getHost() == null ||
                !WebDestinations.mediaHost(site, uri.getHost()) || uri.getPort() != -1 ||
                uri.getRawUserInfo() != null || uri.getRawFragment() != null ||
                uri.getRawQuery() != null || uri.getRawPath().length() < 2) {
            throw new IllegalArgumentException("E_WEB_MEDIA_URL");
        }
        if (site == WebSite.GELBOORU && !uri.getRawPath().matches("/{1,2}(?:images|thumbnails|samples|videos)/[^?#]+")) {
            throw new IllegalArgumentException("E_WEB_MEDIA_URL");
        }
        return uri;
    }

    static String query(WebSite site, String input) {
        if (input == null) throw new IllegalArgumentException("E_WEB_TAGS");
        String tags = input.trim();
        if (site == WebSite.GELBOORU && tags.isEmpty()) return "";
        if (tags.length() > 380 || tags.isEmpty()) throw new IllegalArgumentException("E_WEB_TAGS");
        String[] words = tags.split("\\s+");
        if (words.length > 10) throw new IllegalArgumentException("E_WEB_TAGS");
        StringBuilder terms = new StringBuilder();
        boolean rating = false;
        boolean order = false;
        boolean positive = false;
        int count = 0;
        for (String token : words) {
            if (!rating && site == WebSite.GELBOORU && RATING.matcher(token).matches()) {
                rating = true;
                continue;
            }
            if (!order && ORDER.matcher(token).matches()) {
                order = true;
                continue;
            }
            if (!token.matches("-?[\\p{L}\\p{N}_().+'!?-]{1,80}") || token.equals("-")) {
                throw new IllegalArgumentException("E_WEB_TAGS");
            }
            if (!token.startsWith("-")) positive = true;
            if (count++ > 0) terms.append(' ');
            terms.append(token);
        }
        if (count > 8 || terms.length() > 320 || (!positive && (count > 0 || site != WebSite.GELBOORU))) {
            throw new IllegalArgumentException("E_WEB_TAGS");
        }
        String query = String.join(" ", words);
        return site.requiredRatingTag.isEmpty() ? query : query + " " + site.requiredRatingTag;
    }

    static String gelbooruRating(String query) {
        for (String token : query.split(" ")) {
            Matcher rating = RATING.matcher(token);
            if (rating.matches()) return rating.group(1);
        }
        return "";
    }

    static boolean matchesGelbooruRating(String requested, String received) {
        return requested.isEmpty() || requested.equalsIgnoreCase(received)
                || (received.length() == 1 && requested.regionMatches(true, 0, received, 0, 1));
    }

    static boolean gelbooruGate(URI destination) {
        return "https".equals(destination.getScheme()) && "gelbooru.com".equals(destination.getHost())
                && destination.getPort() == -1 && destination.getRawUserInfo() == null
                && "/hotlink.php".equals(destination.getPath());
    }

    static String mime(URI uri) {
        String path = uri.getPath().toLowerCase(java.util.Locale.ROOT);
        if (path.endsWith(".jpg") || path.endsWith(".jpeg")) return "image/jpeg";
        if (path.endsWith(".png")) return "image/png";
        if (path.endsWith(".webp")) return "image/webp";
        if (path.endsWith(".gif")) return "image/gif";
        if (path.endsWith(".mp4")) return "video/mp4";
        if (path.endsWith(".webm")) return "video/webm";
        return "";
    }

    static long contentRange(int status, String value, long offset, int length) throws IOException {
        if (status == 200) throw new IOException("E_WEB_NO_RANGES");
        if (status != 206 || value == null || value.length() > 100 || offset < 0 ||
                offset >= MAX_MEDIA || length < 1 || length > RANGE) throw new IOException("E_WEB_RANGE");
        Matcher fields = CONTENT_RANGE.matcher(value);
        if (!fields.matches()) throw new IOException("E_WEB_RANGE");
        try {
            long start = Long.parseLong(fields.group(1));
            long end = Long.parseLong(fields.group(2));
            long size = Long.parseLong(fields.group(3));
            if (start != offset || end != offset + length - 1 || end >= size || size > MAX_MEDIA) {
                throw new IOException("E_WEB_RANGE");
            }
            return size;
        } catch (NumberFormatException invalid) {
            throw new IOException("E_WEB_RANGE");
        }
    }
}
