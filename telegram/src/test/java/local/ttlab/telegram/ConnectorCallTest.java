package local.ttlab.telegram;

import org.junit.Test;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

public class ConnectorCallTest {
    @Test public void interruptingSignInWaiterDoesNotDiscardTheLoginChallenge() throws Exception {
        ConnectorCall call = new ConnectorCall(false);
        AtomicBoolean closed = new AtomicBoolean();
        java.util.concurrent.FutureTask<Void> pending = new java.util.concurrent.FutureTask<>(() -> null);
        call.withAbort(() -> closed.set(true), () -> {
            call.cancel(pending);
            return null;
        });
        assertTrue(pending.isCancelled());
        assertFalse(closed.get());
    }

    @Test public void cancellingActiveBinderCallUnblocksTheNextTask() throws Exception {
        ExecutorService engine = Executors.newSingleThreadExecutor();
        CountDownLatch entered = new CountDownLatch(1);
        CountDownLatch released = new CountDownLatch(1);
        AtomicInteger closes = new AtomicInteger();
        ConnectorCall call = new ConnectorCall(true);
        try {
            Future<?> active = engine.submit(() -> call.withAbort(() -> {
                closes.incrementAndGet();
                released.countDown();
            }, () -> {
                entered.countDown();
                awaitIgnoringInterrupt(released);
                return null;
            }));
            assertTrue(entered.await(3, TimeUnit.SECONDS));
            Future<String> following = engine.submit(() -> "following request");

            call.cancel(active);
            call.cancel(active);

            assertTrue(active.isCancelled());
            assertEquals("following request", following.get(3, TimeUnit.SECONDS));
            assertEquals(1, closes.get());
        } finally {
            released.countDown();
            engine.shutdownNow();
        }
    }

    @Test public void cancellationBeforeBinderCallSkipsIt() throws Exception {
        ExecutorService engine = Executors.newSingleThreadExecutor();
        CountDownLatch entered = new CountDownLatch(1);
        CountDownLatch proceed = new CountDownLatch(1);
        AtomicBoolean sent = new AtomicBoolean();
        AtomicBoolean closed = new AtomicBoolean();
        AtomicBoolean rejected = new AtomicBoolean();
        ConnectorCall call = new ConnectorCall(true);
        try {
            Future<?> active = engine.submit(() -> {
                entered.countDown();
                awaitIgnoringInterrupt(proceed);
                try {
                    call.withAbort(() -> closed.set(true), () -> {
                        sent.set(true);
                        return null;
                    });
                } catch (IllegalStateException cancelled) {
                    rejected.set("E_TELEGRAM_CANCELLED".equals(cancelled.getMessage()));
                }
                return null;
            });
            assertTrue(entered.await(3, TimeUnit.SECONDS));
            call.cancel(active);
            proceed.countDown();

            assertTrue(engine.submit(rejected::get).get(3, TimeUnit.SECONDS));
            assertFalse(sent.get());
            assertFalse(closed.get());
        } finally {
            proceed.countDown();
            engine.shutdownNow();
        }
    }

    @Test public void cancellationAfterBinderReplyLeavesTheSessionOpen() throws Exception {
        ExecutorService engine = Executors.newSingleThreadExecutor();
        CountDownLatch replied = new CountDownLatch(1);
        CountDownLatch finish = new CountDownLatch(1);
        AtomicBoolean closed = new AtomicBoolean();
        ConnectorCall call = new ConnectorCall(true);
        try {
            Future<?> active = engine.submit(() -> {
                call.withAbort(() -> closed.set(true), () -> "reply");
                replied.countDown();
                awaitIgnoringInterrupt(finish);
                return null;
            });
            assertTrue(replied.await(3, TimeUnit.SECONDS));
            call.cancel(active);

            assertTrue(active.isCancelled());
            assertFalse(closed.get());
        } finally {
            finish.countDown();
            engine.shutdownNow();
        }
    }

    private static void awaitIgnoringInterrupt(CountDownLatch latch) {
        for (;;) {
            try {
                latch.await();
                return;
            } catch (InterruptedException ignored) {
                // Binder waits for the remote reply even when the Java thread is interrupted.
            }
        }
    }
}
