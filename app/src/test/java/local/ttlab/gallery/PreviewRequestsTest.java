package local.ttlab.gallery;

import org.junit.Test;

import java.io.IOException;
import java.util.ArrayDeque;
import java.util.Queue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

public class PreviewRequestsTest {
    private final Item item = new Item(12, 2, "clip.mp4", "video/mp4", 265, 50, 32, 32, 1);

    @Test public void retriesAVisibleThumbnailAfterQueueSaturation() {
        ManualExecutor pool = new ManualExecutor();
        Queue<Runnable> delayed = new ArrayDeque<>();
        AtomicInteger reads = new AtomicInteger(), updates = new AtomicInteger();
        PreviewRequests requests = new PreviewRequests((item, prefetched) -> {
            reads.incrementAndGet();
            return null;
        }, pool, () -> true, Runnable::run, (work, millis) -> delayed.add(work));
        pool.full = true;
        requests.request(item, this, preview -> updates.incrementAndGet());
        assertEquals(0, updates.get());
        assertEquals(1, delayed.size());
        pool.full = false;
        delayed.remove().run();
        pool.tasks.remove().run();
        assertEquals(1, reads.get());
        assertEquals(1, updates.get());
        requests.close();
        pool.shutdown();
    }

    @Test public void aRetiredTileDoesNotRetryAfterLeavingTheViewport() {
        ManualExecutor pool = new ManualExecutor();
        Queue<Runnable> delayed = new ArrayDeque<>();
        AtomicInteger reads = new AtomicInteger(), updates = new AtomicInteger();
        PreviewRequests requests = new PreviewRequests((item, prefetched) -> {
            reads.incrementAndGet();
            throw new IOException("E_CONNECTOR_UNAVAILABLE");
        }, pool, () -> true, Runnable::run, (work, millis) -> delayed.add(work));
        requests.request(item, this, preview -> updates.incrementAndGet());
        pool.tasks.remove().run();
        assertEquals(1, delayed.size());
        requests.retain(java.util.Collections.emptySet());
        delayed.remove().run();
        assertTrue(pool.tasks.isEmpty());
        assertEquals(1, reads.get());
        assertEquals(0, updates.get());
        requests.close();
        pool.shutdown();
    }

    @Test public void aTransientReadRetriesOnceWhileAPermissionErrorDoesNotRetry() {
        ManualExecutor pool = new ManualExecutor();
        Queue<Runnable> delayed = new ArrayDeque<>();
        AtomicInteger reads = new AtomicInteger(), updates = new AtomicInteger();
        PreviewRequests requests = new PreviewRequests((item, prefetched) -> {
            if (reads.incrementAndGet() == 1) throw new IOException("E_CONNECTOR_UNAVAILABLE");
            throw new SecurityException("Authorization revoked");
        }, pool, () -> true, Runnable::run, (work, millis) -> delayed.add(work));
        requests.request(item, this, preview -> updates.incrementAndGet());
        pool.tasks.remove().run();
        delayed.remove().run();
        pool.tasks.remove().run();
        assertTrue(delayed.isEmpty());
        assertEquals(2, reads.get());
        assertEquals(1, updates.get());
        requests.close();
        pool.shutdown();
    }

    private static final class ManualExecutor extends ThreadPoolExecutor {
        final Queue<Runnable> tasks = new ArrayDeque<>();
        boolean full;

        ManualExecutor() {
            super(1, 1, 0, TimeUnit.SECONDS, new LinkedBlockingQueue<>());
        }

        @Override public void execute(Runnable command) {
            if (full) throw new RejectedExecutionException("Queue full");
            tasks.add(command);
        }
    }
}
