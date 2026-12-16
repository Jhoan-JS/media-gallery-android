package local.ttlab.gallery;

import android.graphics.Bitmap;
import android.os.Handler;
import android.os.Looper;

import java.io.FileNotFoundException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;

/** One grid owns its bounded work. Jobs and listeners are managed on the UI thread. */
final class PreviewRequests implements AutoCloseable {
    private static final int MAX_JOBS = 128;
    private static final int MAX_QUEUE_RETRIES = 4;
    private static final int MAX_READ_RETRIES = 1;

    @FunctionalInterface
    interface Loader {
        Bitmap read(Item item, boolean prefetched) throws Exception;
    }

    @FunctionalInterface
    interface Delay {
        void post(Runnable work, long millis);
    }

    private final Loader loader;
    private final BooleanSupplier allowed;
    private final Consumer<Runnable> ui;
    private final Delay delay;
    private final ThreadPoolExecutor pool;
    private final Map<String, Work> jobs = new HashMap<>();
    private boolean closed;

    PreviewRequests(MediaCache media, ThreadPoolExecutor pool, BooleanSupplier allowed, Consumer<Runnable> ui) {
        this(media, pool, allowed, ui, false);
    }

    PreviewRequests(MediaCache media, ThreadPoolExecutor pool, BooleanSupplier allowed, Consumer<Runnable> ui,
                    boolean localOnly) {
        this((item, prefetched) -> localOnly ? media.availableDisplayThumbnail(item)
                : media.displayThumbnail(item, prefetched), pool, allowed, ui, new Handler(Looper.getMainLooper())::postDelayed);
    }

    PreviewRequests(Loader loader, ThreadPoolExecutor pool, BooleanSupplier allowed, Consumer<Runnable> ui,
                    Delay delay) {
        this.loader = loader;
        this.pool = pool;
        this.allowed = allowed;
        this.ui = ui;
        this.delay = delay;
    }

    void request(Item item, Object owner, Consumer<Bitmap> ready) {
        if (closed || !allowed.getAsBoolean()) return;
        String key = item.cacheKey();
        Work work = jobs.get(key);
        boolean fresh = work == null;
        if (fresh) {
            if (jobs.size() >= MAX_JOBS) return;
            work = new Work(item, owner == null, new HashMap<>(), 0);
            jobs.put(key, work);
        }
        if (owner != null && ready != null) work.listeners.put(owner, ready);
        if (fresh) submit(work);
    }

    private void submit(Work work) {
        if (jobs.get(work.key) != work) return;
        if (closed || !allowed.getAsBoolean()) {
            jobs.remove(work.key);
            return;
        }
        try {
            pool.execute(work);
        } catch (RejectedExecutionException busy) {
            if (!work.listeners.isEmpty() && !pool.isShutdown() && work.queueRetries < MAX_QUEUE_RETRIES) {
                long wait = 125L << work.queueRetries++;
                delay.post(() -> submit(work), wait);
            } else {
                deliver(work, null);
            }
        }
    }

    void retain(Set<String> keys) {
        List<Work> obsolete = new ArrayList<>();
        for (Iterator<Map.Entry<String, Work>> it = jobs.entrySet().iterator(); it.hasNext();) {
            Map.Entry<String, Work> entry = it.next();
            if (!keys.contains(entry.getKey())) {
                obsolete.add(entry.getValue());
                it.remove();
            }
        }
        cancel(obsolete);
    }

    void cancel() {
        List<Work> cancelled = new ArrayList<>(jobs.values());
        jobs.clear();
        cancel(cancelled);
    }

    private void cancel(List<Work> cancelled) {
        for (Work work : cancelled) {
            pool.remove(work);
            work.cancel(true);
        }
    }

    @Override public void close() {
        closed = true;
        cancel();
    }

    private void deliver(Work work, Bitmap bitmap) {
        jobs.remove(work.key);
        for (Consumer<Bitmap> listener : work.listeners.values()) listener.accept(bitmap);
    }

    private final class Work extends FutureTask<Bitmap> {
        final String key;
        final Item item;
        final boolean prefetched;
        final Map<Object, Consumer<Bitmap>> listeners;
        final int readRetries;
        int queueRetries;

        Work(Item item, boolean prefetched, Map<Object, Consumer<Bitmap>> listeners, int readRetries) {
            super(() -> {
                if (!allowed.getAsBoolean() || Thread.currentThread().isInterrupted()) throw new InterruptedException();
                return loader.read(item, prefetched);
            });
            this.item = item;
            this.prefetched = prefetched;
            this.listeners = listeners;
            this.readRetries = readRetries;
            key = item.cacheKey();
        }

        @Override protected void done() {
            ui.accept(() -> {
                if (jobs.get(key) != this) return;
                if (closed || isCancelled() || !allowed.getAsBoolean()) {
                    jobs.remove(key);
                    return;
                }
                Bitmap bitmap = null;
                boolean transientFailure = false;
                try {
                    bitmap = get();
                } catch (ExecutionException failure) {
                    Throwable cause = failure.getCause();
                    transientFailure = !(cause instanceof FileNotFoundException) && ConnectionRetry.retryable(cause);
                } catch (InterruptedException cancelled) {
                    Thread.currentThread().interrupt();
                }
                if (bitmap == null && !listeners.isEmpty()) {
                    if (prefetched) {
                        retry(0, readRetries);
                        return;
                    }
                    if (transientFailure && readRetries < MAX_READ_RETRIES) {
                        retry(350, readRetries + 1);
                        return;
                    }
                }
                deliver(this, bitmap);
            });
        }

        private void retry(long millis, int attempts) {
            Work next = new Work(item, false, listeners, attempts);
            jobs.put(key, next);
            if (millis > 0) delay.post(() -> submit(next), millis);
            else submit(next);
        }
    }
}
