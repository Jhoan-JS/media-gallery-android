package local.ttlab.telegram;

import android.content.Context;
import tgengine.Client;
import tgengine.Store;
import tgengine.Tgengine;

final class ConnectorTransport {
    private final Client client;
    private volatile boolean closing;

    private ConnectorTransport(Client client) {
        this.client = client;
    }

    static ConnectorTransport open(Context context, long apiId, String apiHash, SecureStore store) throws Exception {
        Store storage = new Store() {
            @Override public byte[] loadSession() throws Exception { return store.loadSession(); }
            @Override public void saveSession(byte[] session) throws Exception { store.saveSession(session); }
        };
        return new ConnectorTransport(Tgengine.newClient(apiId, apiHash, storage));
    }

    boolean available() { return !closing; }

    private void abort() {
        closing = true;
        // Close cancels the Go context before waiting for the in-flight call's mutex.
        // Keep the cancellation listener responsive. The next task joins Close via its sync.Once.
        new Thread(this::close, "TelegramCancel").start();
    }

    String request(String request, ConnectorCall call) throws Exception {
        return call.withAbort(this::abort, () -> client.request(request));
    }
    String password(byte[] password, ConnectorCall call) throws Exception {
        return call.withAbort(this::abort, () -> client.password(password));
    }
    byte[] read(String request, ConnectorCall call) throws Exception {
        return call.withAbort(this::abort, () -> client.read(request));
    }
    void close() { client.close(); }
}
