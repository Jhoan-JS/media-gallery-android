package local.ttlab.official;

import java.net.URI;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.jsoup.Jsoup;
import org.jsoup.nodes.Document;
import org.jsoup.nodes.Element;

final class EromeCatalogue {
    static final String SITE = "https://www.erome.com";

    static final class Album {
        final String id, title, thumbnail;
        Album(String id, String title, String thumbnail) {
            this.id = id;
            this.title = title;
            this.thumbnail = thumbnail;
        }
    }

    static final class Page {
        final List<Album> albums;
        final boolean more;
        final String category;
        Page(List<Album> albums, boolean more, String category) {
            this.albums = albums;
            this.more = more;
            this.category = category;
        }
    }

    static boolean validCategory(String category) {
        return Set.of("all", "straight", "trans", "gay", "hentai").contains(category);
    }

    static String categoryCookie(Map<String, List<String>> headers) {
        for (Map.Entry<String, List<String>> header : headers.entrySet()) {
            if (!"Set-Cookie".equalsIgnoreCase(header.getKey())) continue;
            for (String value : header.getValue()) {
                String pair = value.split(";", 2)[0].trim();
                if (pair.matches("erome_version=[A-Za-z0-9%_+/.=\\-]{1,1024}")) return pair;
            }
        }
        return "";
    }

    private static String icon(Element container) {
        Element use = container == null ? null : container.selectFirst("svg use");
        return use == null ? "" : use.hasAttr("href") ? use.attr("href") : use.attr("xlink:href");
    }

    private static String category(Document doc) {
        Element menu = doc.selectFirst("nav #menu-orientation");
        if (menu == null) return "";
        String selected = icon(menu.previousElementSibling());
        if (selected.isEmpty()) return "";
        for (Element option : menu.select("a[href]")) {
            if (!selected.equals(icon(option))) continue;
            URI link = address(option.absUrl("href"));
            if (https(link, "www.erome.com") && link.getRawPath().startsWith("/version/")) {
                String category = link.getRawPath().substring("/version/".length());
                if (validCategory(category)) return category;
            }
        }
        return "";
    }

    static Page parse(String html, String address, int page) {
        Document doc = Jsoup.parse(html, address);
        if (doc.selectFirst("form#searchForm") == null && doc.selectFirst("#albums") == null) {
            throw new IllegalArgumentException("E_EROME_CATALOGUE");
        }
        List<Album> albums = new ArrayList<>();
        Set<String> ids = new HashSet<>();
        for (Element card : doc.select("#albums .album")) {
            Element link = card.selectFirst("a.album-title[href]");
            if (link == null) continue;
            URI target = address(link.absUrl("href"));
            if (!https(target, "www.erome.com") || !target.getRawPath().matches("/a/[A-Za-z0-9_-]{1,64}")) continue;
            String id = target.getRawPath().substring(3);
            String title = link.text().trim();
            if (title.isEmpty() || !ids.add(id)) continue;
            String poster = "";
            for (Element img : card.select("img.album-thumbnail[src]")) {
                String candidate = img.absUrl("src");
                if (thumbnail(candidate)) {
                    poster = candidate;
                    break;
                }
            }
            albums.add(new Album(id, title.substring(0, Math.min(title.length(), 280)), poster));
            if (albums.size() == 36) break;
        }

        boolean more = false;
        String path = URI.create(address).getPath();
        for (Element link : doc.select(".pagination a[href]")) {
            URI target = address(link.absUrl("href"));
            if (https(target, "www.erome.com") && path.equals(target.getPath()) && target.getRawQuery() != null
                    && java.util.Arrays.asList(target.getRawQuery().split("&")).contains("page=" + (page + 1))) {
                more = true;
                break;
            }
        }
        return new Page(albums, more, category(doc));
    }

    static boolean thumbnail(String value) {
        URI uri = address(value);
        return https(uri, null) && uri.getHost().matches("s[0-9]{1,4}\\.erome\\.com")
                && uri.getRawPath().matches("(?i)/[^?#]{1,512}\\.(?:jpg|jpeg|png|webp|avif)");
    }

    private static boolean https(URI uri, String host) {
        return uri != null && "https".equals(uri.getScheme()) && uri.getHost() != null
                && (host == null || host.equals(uri.getHost())) && uri.getUserInfo() == null
                && (uri.getPort() == -1 || uri.getPort() == 443);
    }

    private static URI address(String value) {
        if (value.length() > 2048) return null;
        try { return URI.create(value); }
        catch (IllegalArgumentException invalid) { return null; }
    }
}
