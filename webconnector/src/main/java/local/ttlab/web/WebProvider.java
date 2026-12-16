package local.ttlab.web;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.OutputStream;
import java.util.List;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

public final class WebProvider extends ContentProvider {
    private static final String[] POSTS = {
        "id", "channel", "name", "mime", "size", "date", "width", "height",
        "duration", "revision", "content_key", "tags"
    };
    private final ThreadPoolExecutor pipes = new ThreadPoolExecutor(3, 3, 20,
            TimeUnit.SECONDS, new ArrayBlockingQueue<>(4));
    private final ConcurrentHashMap<String, Transfer> transfers = new ConcurrentHashMap<>();

    private static final class Transfer {
        final String live;
        final ParcelFileDescriptor output;
        final CancellationSignal signal = new CancellationSignal();

        Transfer(String live, ParcelFileDescriptor output) {
            this.live = live;
            this.output = output;
        }

        void cancel() {
            signal.cancel();
            try { output.closeWithError("E_WEB_CANCELED"); } catch (IOException ignored) { }
        }
    }

    @Override public boolean onCreate() {
        pipes.allowCoreThreadTimeOut(true);
        return true;
    }

    private WebSettings settings(Uri uri) throws Exception {
        WebSettings.requireProvider(getContext(), getCallingPackage());
        return WebSettings.get(getContext(), WebSite.require(uri.getQueryParameter("site")));
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) {
        return query(uri, projection, selection, args, sort, null);
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args,
                                  String sort, CancellationSignal cancellation) {
        List<String> path = uri.getPathSegments();
        CancellationSignal signal = cancellation == null ? new CancellationSignal() : cancellation;
        try {
            WebSettings settings = settings(uri);
            if (selection != null || args != null || sort != null || projection != null) throw new IllegalArgumentException();
            if (path.equals(List.of("status"))) {
                MatrixCursor cursor = new MatrixCursor(new String[]{"enabled"});
                WebSettings.Config config = settings.config();
                cursor.addRow(new Object[]{config != null && config.enabled ? 1 : 0});
                Bundle status = new Bundle();
                status.putBoolean("configured", config != null);
                cursor.setExtras(status);
                return cursor;
            }
            boolean identity = path.equals(List.of("identity"));
            String token = uri.getQueryParameter("live");
            WebSettings.Access access = settings.access(identity ? null : required(uri, "account", "[0-9a-f]{64}"), token);
            WebSettings.Config config = access.config;
            WebNetwork network = access.network;
            long generation = access.generation;
            if (identity) {
                MatrixCursor cursor = new MatrixCursor(new String[]{"account"});
                cursor.addRow(new Object[]{config.account});
                return cursor;
            }
            if (path.equals(List.of("search"))) {
                if (uri.getEncodedQuery() == null || uri.getEncodedQuery().length() > 4400) throw new IllegalArgumentException();
                int page = Integer.parseInt(required(uri, "page", "[0-9]{1,2}"));
                WebNetwork.Page result = network.search(config, generation, uri.getQueryParameter("tags"), page, signal);
                network.current(generation);
                MatrixCursor cursor = new MatrixCursor(POSTS, result.posts.size());
                for (WebNetwork.Post post : result.posts) {
                    cursor.addRow(new Object[]{post.id, 1, "Publicación #" + post.id, post.mime, 0L,
                        post.date, post.width, post.height, 0, post.revision, "", post.tags});
                }
                Bundle extras = new Bundle();
                extras.putInt("next", result.more ? page + 1 : -1);
                cursor.setExtras(extras);
                return cursor;
            }
            if (path.size() == 2 && "describe".equals(path.get(0))) {
                WebNetwork.Post post = network.lookup(config, generation,
                        positiveId(path.get(1)), required(uri, "revision", "[0-9a-f]{64}"), signal);
                WebNetwork.Representation rep = network.describe(post, generation, signal);
                network.remember(post, rep, generation);
                MatrixCursor cursor = new MatrixCursor(new String[]{"size", "version"});
                cursor.addRow(new Object[]{rep.length, rep.version});
                return cursor;
            }
            throw new IllegalArgumentException("E_WEB_REQUEST");
        } catch (Exception failed) {
            MatrixCursor cursor = new MatrixCursor(new String[]{"error"});
            Bundle extras = new Bundle();
            extras.putString("error", error(failed));
            cursor.setExtras(extras);
            return cursor;
        }
    }

    @Override public Bundle call(String method, String arg, Bundle extras) {
        WebSettings.requireProvider(getContext(), getCallingPackage());
        if (arg == null || !arg.matches("[0-9a-f-]{36}")) throw new IllegalArgumentException("E_WEB_REQUEST");
        if ("beginGelbooru".equals(method) || "endGelbooru".equals(method)) {
            try {
                WebSettings gelbooru = WebSettings.get(getContext(), WebSite.GELBOORU);
                boolean begun = "beginGelbooru".equals(method);
                boolean changed = begun
                        ? gelbooru.startLive(arg, extras == null ? null : extras.getBinder("owner"),
                                () -> cancelTransfers(arg))
                        : gelbooru.endLive(arg);
                Bundle result = new Bundle();
                result.putBoolean("active", changed);
                return result;
            } catch (Exception unavailable) { return Bundle.EMPTY; }
        }
        if (!"cancel".equals(method)) throw new IllegalArgumentException("E_WEB_REQUEST");
        Transfer transfer = transfers.get(arg);
        if (transfer != null) transfer.cancel();
        return Bundle.EMPTY;
    }

    private void cancelTransfers(String live) {
        for (Transfer transfer : transfers.values()) {
            if (live.equals(transfer.live)) transfer.cancel();
        }
    }

    @Override public AssetFileDescriptor openAssetFile(Uri uri, String mode, CancellationSignal callerCancel)
            throws FileNotFoundException {
        try {
            if (!"r".equals(mode)) throw new IllegalArgumentException("E_WEB_REQUEST");
            WebSettings settings = settings(uri);
            String live = uri.getQueryParameter("live");
            WebSettings.Access access = settings.access(required(uri, "account", "[0-9a-f]{64}"), live);
            List<String> parts = uri.getPathSegments();
            if (parts.size() != 2) throw new IllegalArgumentException("E_WEB_REQUEST");
            boolean thumb = "thumb".equals(parts.get(0));
            if (!thumb && !"range".equals(parts.get(0))) throw new IllegalArgumentException("E_WEB_REQUEST");
            int id = positiveId(parts.get(1));
            String revision = required(uri, "revision", "[0-9a-f]{64}");
            String token = required(uri, "request", "[0-9a-f-]{36}");
            long offset = thumb ? 0 : Long.parseLong(required(uri, "offset", "[0-9]{1,10}"));
            int length = thumb ? 0 : Integer.parseInt(required(uri, "length", "[0-9]{1,6}"));
            if (!thumb && (length < 1 || length > WebPolicy.RANGE)) throw new IllegalArgumentException("E_WEB_RANGE");
            String version = thumb ? "" : required(uri, "version", "[0-9a-f]{64}");
            if (callerCancel != null) callerCancel.throwIfCanceled();
            ParcelFileDescriptor[] pair = ParcelFileDescriptor.createReliablePipe();
            Transfer transfer = new Transfer(live, pair[1]);
            if (transfers.putIfAbsent(token, transfer) != null) {
                pair[0].close();
                pair[1].close();
                throw new IOException("E_WEB_REQUEST");
            }
            try {
                access.network.current(access.generation);
                pipes.execute(() -> write(transfer, access, token, id, revision, thumb, version, offset, length));
            } catch (IOException | RuntimeException rejected) {
                transfers.remove(token, transfer);
                pair[0].close();
                pair[1].close();
                throw new IOException("E_WEB_BUSY");
            }
            return new AssetFileDescriptor(pair[0], 0, AssetFileDescriptor.UNKNOWN_LENGTH);
        } catch (Exception failed) { throw new FileNotFoundException(error(failed)); }
    }

    @Override public AssetFileDescriptor openAssetFile(Uri uri, String mode) throws FileNotFoundException {
        return openAssetFile(uri, mode, null);
    }

    private void write(Transfer transfer, WebSettings.Access access, String token, int id, String revision,
                       boolean thumb, String version, long offset, int length) {
        WebNetwork network = access.network;
        long generation = access.generation;
        CancellationSignal signal = transfer.signal;
        try {
            byte[] bytes;
            if (thumb) {
                WebNetwork.Post post = network.lookup(access.config, generation, id, revision, signal);
                bytes = network.thumbnail(post, generation, signal);
            } else {
                bytes = network.describedRange(id, version, revision, generation, offset, length, signal);
            }
            network.current(generation);
            if (!getContext().getSystemService(android.os.UserManager.class).isUserForeground())
                throw new SecurityException("E_WEB_CALLER");
            signal.throwIfCanceled();
            try (OutputStream stream = new ParcelFileDescriptor.AutoCloseOutputStream(transfer.output)) {
                stream.write(bytes);
            }
        } catch (Exception failed) {
            try { transfer.output.closeWithError(error(failed)); } catch (IOException ignored) { }
        } finally { transfers.remove(token, transfer); }
    }

    private static int positiveId(String raw) {
        int id = Integer.parseInt(raw);
        if (id <= 0 || !raw.equals(Integer.toString(id))) throw new IllegalArgumentException("E_WEB_REQUEST");
        return id;
    }

    private static String required(Uri uri, String field, String pattern) {
        String value = uri.getQueryParameter(field);
        if (value == null || value.length() > 128 || !value.matches(pattern)) throw new IllegalArgumentException("E_WEB_REQUEST");
        return value;
    }

    private static String error(Exception failure) {
        String message = failure.getMessage();
        if (message != null && message.matches("E_WEB_[A-Z0-9_]{1,30}")) return message;
        if (failure instanceof android.os.OperationCanceledException) return "E_WEB_CANCELED";
        if (failure instanceof SecurityException) return "E_WEB_CALLER";
        if (failure instanceof IOException) return "E_WEB_NETWORK";
        return "E_WEB_RESPONSE";
    }

    @Override public String getType(Uri uri) { return null; }
    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { throw new UnsupportedOperationException(); }
    @Override public int delete(Uri uri, String selection, String[] args) { throw new UnsupportedOperationException(); }
}
