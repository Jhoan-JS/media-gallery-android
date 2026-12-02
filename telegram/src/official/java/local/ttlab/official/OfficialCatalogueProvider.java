package local.ttlab.official;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageManager;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.os.UserManager;
import android.util.LruCache;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

import local.ttlab.telegram.BuildConfig;

public final class OfficialCatalogueProvider extends ContentProvider {
    private static final String[] COLUMNS = {"id", "title", "seconds", "topics"};
    private static final String SITE = "https://www.pornhub.com";
    private static final int LAST_PAGE = 50;
    private final LruCache<String, Uri[]> thumbnails = new LruCache<>(1600);
    private final LruCache<String, String> eromeCategories = new LruCache<>(4);
    private final ThreadPoolExecutor imageRequests = new ThreadPoolExecutor(3, 3, 15L,
            TimeUnit.SECONDS, new ArrayBlockingQueue<>(24));

    @Override public boolean onCreate() {
        imageRequests.allowCoreThreadTimeOut(true);
        return true;
    }

    static boolean allowedCaller(Context context, String caller) {
        return BuildConfig.GALLERY_PACKAGE.equals(caller)
                && context.getPackageManager().checkSignatures(caller, context.getPackageName())
                   == PackageManager.SIGNATURE_MATCH
                && context.getSystemService(UserManager.class).isUserForeground();
    }

    static boolean videoId(String id) {
        return id != null && id.matches("[A-Za-z0-9_-]{1,64}");
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        return query(uri, projection, selection, args, order, null);
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args,
                                  String order, CancellationSignal cancellation) {
        verifyCaller();
        String term = uri.getQueryParameter("q");
        String sort = uri.getQueryParameter("sort");
        String requestedCategory = uri.getQueryParameter("category");
        String category = requestedCategory == null ? "all" : requestedCategory;
        String pageNumber = uri.getQueryParameter("page");
        boolean erome = "/erome/search".equals(uri.getPath());
        if ((!erome && !"/search".equals(uri.getPath())) || projection != null || selection != null || args != null
                || order != null || term == null || term.length() > 120
                || (!"relevance".equals(sort) && !"newest".equals(sort))
                || !(erome ? EromeCatalogue.validCategory(category) : validCategory(category))
                || pageNumber == null || !pageNumber.matches("[1-9][0-9]?")) {
            throw new IllegalArgumentException("E_OFFICIAL_QUERY");
        }
        int page = Integer.parseInt(pageNumber);
        if (page > LAST_PAGE) throw new IllegalArgumentException("E_OFFICIAL_QUERY");
        if (erome) return erome(term, sort, category, page, cancellation);
        Uri.Builder url = Uri.parse(SITE + "/webmasters/search").buildUpon()
                .appendQueryParameter("search", term).appendQueryParameter("page", pageNumber);
        if ("newest".equals(sort)) url.appendQueryParameter("ordering", "newest");
        if ("gay".equals(category) || "transgender".equals(category)) url.appendQueryParameter("category", category);
        MatrixCursor result = new MatrixCursor(COLUMNS);
        Bundle status = new Bundle();
        status.putString("category", category);
        try {
            byte[] json = fetch(url.build(), "application/json", 600_000, cancellation, "");
            JSONObject response = new JSONObject(new String(json, StandardCharsets.UTF_8));
            JSONArray videos = response.optJSONArray("videos");
            if (videos == null) {
                if (!endOfCatalogue(response.optString("code"))) throw new IOException("E_OFFICIAL_RESPONSE");
                videos = new JSONArray();
            }
            int count = Math.min(30, videos.length());
            for (int index = 0; index < count; index++) {
                JSONObject video = videos.optJSONObject(index);
                if (video == null) continue;
                if (!"all".equals(category)) {
                    JSONArray labels = video.optJSONArray("categories");
                    if (!category.equals(catalogueCategory(video.optString("segment"),
                            hasCategoryLabel(labels, "transgender"), hasCategoryLabel(labels, "gay")))) continue;
                }
                String id = video.optString("video_id");
                String title = video.optString("title").trim();
                if (!videoId(id) || title.isEmpty()) continue;
                Uri preview = Uri.parse(video.optString("default_thumb"));
                Uri alternate = Uri.parse(video.optString("thumb"));
                if (secureThumbnail(preview) || secureThumbnail(alternate)) {
                    thumbnails.put(id, new Uri[]{preview, alternate});
                }
                result.addRow(new Object[]{id, title.substring(0, Math.min(title.length(), 280)),
                        duration(video.optString("duration")), topics(video.optJSONArray("tags"))});
            }
            status.putBoolean("more", hasNextPage(videos.length(), page));
        } catch (Exception failure) {
            result.close();
            result = new MatrixCursor(COLUMNS);
            status.putBoolean("error", true);
        }
        result.setExtras(status);
        return result;
    }

    private Cursor erome(String term, String sort, String category, int page, CancellationSignal cancellation) {
        boolean newest = "newest".equals(sort);
        String path = term.isEmpty() ? (newest ? "/explore/new" : "/explore") : "/search";
        Uri.Builder url = Uri.parse(EromeCatalogue.SITE + path).buildUpon();
        if (!term.isEmpty()) {
            url.appendQueryParameter("q", term);
            if (newest) url.appendQueryParameter("o", "new");
        }
        if (page > 1) url.appendQueryParameter("page", Integer.toString(page));
        Uri address = url.build();
        MatrixCursor result = new MatrixCursor(COLUMNS);
        Bundle status = new Bundle();
        status.putString("category", category);
        try {
            String cookie = "all".equals(category) ? "" : eromeCategory(category, cancellation);
            byte[] html = fetch(address, "text/html", 1_000_000, cancellation, cookie);
            EromeCatalogue.Page feed = EromeCatalogue.parse(new String(html, StandardCharsets.UTF_8), address.toString(), page);
            if (!category.equals(feed.category)) {
                eromeCategories.remove(category);
                throw new IOException("E_EROME_CATEGORY");
            }
            for (EromeCatalogue.Album album : feed.albums) {
                if (!album.thumbnail.isEmpty()) thumbnails.put("erome/" + album.id, new Uri[]{Uri.parse(album.thumbnail)});
                result.addRow(new Object[]{album.id, album.title, 0, ""});
            }
            status.putBoolean("more", page < LAST_PAGE && feed.more);
        } catch (Exception failure) {
            status.putBoolean("error", true);
        }
        result.setExtras(status);
        return result;
    }

    private String eromeCategory(String category, CancellationSignal cancel) throws IOException {
        String cached = eromeCategories.get(category);
        if (cached != null) return cached;
        HttpURLConnection connection = connection(EromeCatalogue.SITE + "/version/" + category);
        connection.setRequestProperty("Referer", EromeCatalogue.SITE + "/explore");
        if (cancel != null) cancel.setOnCancelListener(connection::disconnect);
        try {
            if (cancel != null) cancel.throwIfCanceled();
            int code = connection.getResponseCode();
            if (code != 302 && code != 303) throw new IOException("E_EROME_CATEGORY");
            String cookie = EromeCatalogue.categoryCookie(connection.getHeaderFields());
            if (cookie.isEmpty()) throw new IOException("E_EROME_CATEGORY");
            eromeCategories.put(category, cookie);
            return cookie;
        } finally {
            if (cancel != null) cancel.setOnCancelListener(null);
            connection.disconnect();
        }
    }

    static boolean hasNextPage(int received, int page) {
        return received > 0 && page < LAST_PAGE;
    }

    static boolean endOfCatalogue(String code) {
        return "2001".equals(code);
    }

    private static String topics(JSONArray tags) {
        if (tags == null) return "";
        StringBuilder result = new StringBuilder();
        for (int i = 0; i < Math.min(12, tags.length()); i++) {
            JSONObject entry = tags.optJSONObject(i);
            if (entry == null) continue;
            String tag = entry.optString("tag_name");
            if (tag.isEmpty()) tag = entry.optString("tag");
            if (!tag.isEmpty()) result.append(tag, 0, Math.min(tag.length(), 48)).append(' ');
        }
        return result.toString();
    }

    private static boolean validCategory(String category) {
        return "all".equals(category) || "straight".equals(category) || "gay".equals(category)
                || "transgender".equals(category);
    }

    private static boolean hasCategoryLabel(JSONArray labels, String category) {
        if (labels == null) return false;
        for (int i = 0; i < labels.length(); i++) {
            JSONObject label = labels.optJSONObject(i);
            if (label != null && category.equalsIgnoreCase(label.optString("category").trim())) return true;
        }
        return false;
    }

    static String catalogueCategory(String segment, boolean transgenderLabel, boolean gayLabel) {
        if (transgenderLabel || "transgender".equalsIgnoreCase(segment) || "trans".equalsIgnoreCase(segment)) return "transgender";
        if (gayLabel) return "gay";
        return segment.toLowerCase(java.util.Locale.ROOT);
    }

    static int duration(String value) {
        if (!value.matches("[0-9]{1,5}(:[0-9]{1,2}){0,2}")) return 0;
        int seconds = 0;
        for (String part : value.split(":")) {
            seconds = seconds * 60 + Integer.parseInt(part);
            if (seconds > 86_400) return 0;
        }
        return seconds;
    }

    private static boolean secureThumbnail(Uri url) {
        String host = url.getHost();
        return "https".equals(url.getScheme()) && url.getUserInfo() == null
                && (url.getPort() == -1 || url.getPort() == 443)
                && host != null && host.endsWith(".phncdn.com");
    }

    @Override public AssetFileDescriptor openAssetFile(Uri uri, String mode) throws FileNotFoundException {
        verifyCaller();
        String id = uri.getQueryParameter("id");
        boolean erome = "/erome/thumbnail".equals(uri.getPath());
        Uri[] thumbnail = videoId(id) && (erome || "/thumbnail".equals(uri.getPath())) && "r".equals(mode)
                ? thumbnails.get(erome ? "erome/" + id : id) : null;
        if (thumbnail == null) throw new FileNotFoundException("E_OFFICIAL_THUMBNAIL");
        ParcelFileDescriptor[] pipe;
        try {
            pipe = ParcelFileDescriptor.createPipe();
        } catch (IOException failure) {
            throw new FileNotFoundException("E_OFFICIAL_THUMBNAIL");
        }
        try {
            imageRequests.execute(() -> {
                try (ParcelFileDescriptor.AutoCloseOutputStream out =
                             new ParcelFileDescriptor.AutoCloseOutputStream(pipe[1])) {
                    out.write(fetchThumbnail(thumbnail, erome));
                } catch (IOException ignored) { }
            });
            return new AssetFileDescriptor(pipe[0], 0, AssetFileDescriptor.UNKNOWN_LENGTH);
        } catch (RuntimeException failure) {
            try { pipe[0].close(); } catch (IOException ignored) { }
            try { pipe[1].close(); } catch (IOException ignored) { }
            throw new FileNotFoundException("E_OFFICIAL_THUMBNAIL");
        }
    }

    private static byte[] fetchThumbnail(Uri[] sources, boolean erome) throws IOException {
        Uri attempted = null;
        for (Uri source : sources) {
            if (!(erome ? EromeCatalogue.thumbnail(source.toString()) : secureThumbnail(source)) || source.equals(attempted)) continue;
            attempted = source;
            try {
                return fetch(source, "image/", 600_000, null, "");
            } catch (IOException ignored) { }
        }
        throw new IOException("E_OFFICIAL_THUMBNAIL");
    }

    private static HttpURLConnection connection(String address) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(address).openConnection();
        connection.setInstanceFollowRedirects(false);
        connection.setUseCaches(false);
        connection.setConnectTimeout(7000);
        connection.setReadTimeout(7000);
        return connection;
    }

    private static byte[] fetch(Uri uri, String mime, int max, CancellationSignal cancel, String cookie) throws IOException {
        boolean allowCdnRedirect = "image/".equals(mime);
        boolean erome = allowCdnRedirect && EromeCatalogue.thumbnail(uri.toString());
        for (int redirect = 0; redirect <= 2; redirect++) {
            HttpURLConnection connection = connection(uri.toString());
            if (erome) connection.setRequestProperty("Referer", EromeCatalogue.SITE + "/");
            if (!cookie.isEmpty()) connection.setRequestProperty("Cookie", cookie);
            if (cancel != null) cancel.setOnCancelListener(connection::disconnect);
            try {
                if (cancel != null) cancel.throwIfCanceled();
                int code = connection.getResponseCode();
                if (allowCdnRedirect && (code == 301 || code == 302 || code == 303 || code == 307 || code == 308)) {
                    String location = connection.getHeaderField("Location");
                    if (location == null) throw new IOException("E_OFFICIAL_REDIRECT");
                    Uri next = Uri.parse(new URL(connection.getURL(), location).toString());
                    if (!(erome ? EromeCatalogue.thumbnail(next.toString()) : secureThumbnail(next))) {
                        throw new IOException("E_OFFICIAL_REDIRECT");
                    }
                    uri = next;
                    continue;
                }
                String type = connection.getContentType();
                if (code != 200 || type == null || !type.startsWith(mime)
                        || connection.getContentLength() > max) throw new IOException("E_OFFICIAL_NETWORK");
                return readResponse(connection, max, cancel);
            } finally {
                if (cancel != null) cancel.setOnCancelListener(null);
                connection.disconnect();
            }
        }
        throw new IOException("E_OFFICIAL_REDIRECT");
    }

    private static byte[] readResponse(HttpURLConnection connection, int max, CancellationSignal cancel) throws IOException {
        long deadline = SystemClock.elapsedRealtime() + 15_000;
        try (InputStream in = connection.getInputStream(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[8192];
            for (int n; (n = in.read(buffer)) != -1;) {
                if (cancel != null) cancel.throwIfCanceled();
                if (SystemClock.elapsedRealtime() > deadline || out.size() + n > max) {
                    throw new IOException("E_OFFICIAL_RESPONSE");
                }
                out.write(buffer, 0, n);
            }
            return out.toByteArray();
        }
    }

    private void verifyCaller() {
        if (!allowedCaller(getContext(), getCallingPackage())) throw new SecurityException("E_OFFICIAL_CALLER");
    }

    @Override public String getType(Uri uri) { return null; }
    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int delete(Uri uri, String selection, String[] args) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { throw new UnsupportedOperationException(); }
}
