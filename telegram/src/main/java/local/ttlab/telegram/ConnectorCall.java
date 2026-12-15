package local.ttlab.telegram;

import java.util.concurrent.Callable;
import java.util.concurrent.Future;

/** Connects cancellation of one queued task to the Binder call it is currently making. */
final class ConnectorCall {
    private final boolean canAbortSession;
    private boolean cancelled;
    private Runnable abort;

    ConnectorCall(boolean canAbortSession) {
        this.canAbortSession = canAbortSession;
    }

    synchronized void checkCancelled() {
        if (cancelled) throw new IllegalStateException("E_TELEGRAM_CANCELLED");
    }

    <T> T withAbort(Runnable abort, Callable<T> work) throws Exception {
        synchronized (this) {
            checkCancelled();
            this.abort = abort;
        }
        try {
            return work.call();
        } finally {
            synchronized (this) {
                this.abort = null;
            }
        }
    }

    synchronized void cancel(Future<?> future) {
        if (!future.cancel(true)) return;
        cancelled = true;
        // Keep the engine task from reusing the transport before the close is sent.
        // A setup screen may disappear during sign-in. Preserve its pending code and session.
        if (canAbortSession && abort != null) abort.run();
    }
}
