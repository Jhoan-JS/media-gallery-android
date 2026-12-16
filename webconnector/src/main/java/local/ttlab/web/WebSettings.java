package local.ttlab.web;

import android.content.Context;
import android.os.Binder;
import android.os.IBinder;
import android.os.Process;
import android.os.RemoteException;
import android.os.UserManager;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

final class WebSettings {
    private static final java.util.EnumMap<WebSite, WebSettings> INSTANCES = new java.util.EnumMap<>(WebSite.class);
    final WebSite site;
    private final Context context;
    private final WebNetwork network;
    private final WebNetwork.Limits limits = new WebNetwork.Limits();
    private final java.util.Map<String, LiveSession> liveSessions = new java.util.HashMap<>();
    private final SecureStore store;
    private Config config;


    static final class Config {
        final String user, key, account;
        final boolean enabled;
        Config(String user, String key, String account, boolean enabled) {
            this.user = user;
            this.key = key;
            this.account = account;
            this.enabled = enabled;
        }
    }

    static final class Access {
        final Config config;
        final WebNetwork network;
        final long generation;

        Access(Config config, WebNetwork network) {
            this.config = config;
            this.network = network;
            generation = network.generation();
        }
    }

    WebSettings(Context context, WebSite site, SecureStore store, Config config) {
        this.site = site;
        this.context = context;
        network = site == WebSite.GELBOORU ? null : new WebNetwork(context, site, limits);
        this.store = store;
        this.config = config;
    }

    private static Config load(SecureStore store) throws Exception {
        byte[] bytes = store.get("settings");
        if (bytes == null) return null;
        try {
            JSONObject value = new JSONObject(new String(bytes, StandardCharsets.UTF_8));
            return new Config(value.getString("user"), value.getString("key"),
                    value.getString("account"), value.getBoolean("enabled"));
        } finally { java.util.Arrays.fill(bytes, (byte) 0); }
    }

    static synchronized WebSettings get(Context context, WebSite site) throws Exception {
        WebSettings settings = INSTANCES.get(site);
        if (settings == null) {
            Context app = context.getApplicationContext();
            SecureStore store = new SecureStore(app, site.directory);
            settings = new WebSettings(app, site, store, load(store));
            INSTANCES.put(site, settings);
        }
        return settings;
    }

    static void requireCaller(Context context, String name, int uid) {
        android.content.pm.PackageManager pm = context.getPackageManager();
        if (!WebHost.GALLERY_PACKAGE.equals(name) || uid / 100000 != Process.myUid() / 100000 ||
                !context.getSystemService(UserManager.class).isUserForeground() ||
                pm.checkSignatures(context.getPackageName(), name) !=
                        android.content.pm.PackageManager.SIGNATURE_MATCH) {
            throw new SecurityException("E_WEB_CALLER");
        }
        try {
            if (pm.getPackageUid(name, 0) != uid) throw new SecurityException("E_WEB_CALLER");
        } catch (android.content.pm.PackageManager.NameNotFoundException unknown) {
            throw new SecurityException("E_WEB_CALLER");
        }
    }

    static void requireProvider(Context context, String name) {
        if (WebHost.GALLERY_PACKAGE.equals(context.getPackageName()) && Binder.getCallingUid() == Process.myUid()) {
            requireCaller(context, context.getPackageName(), Process.myUid());
            return;
        }
        context.enforceCallingPermission(WebHost.PERMISSION, "E_WEB_CALLER");
        requireCaller(context, name, Binder.getCallingUid());
    }

    synchronized Config config() { return config; }

    private final class LiveSession implements IBinder.DeathRecipient {
        final String token;
        final IBinder owner;
        final Runnable cancelTransfers;
        final WebNetwork network = new WebNetwork(context, site, limits);

        LiveSession(String token, IBinder owner, Runnable cancelTransfers) {
            this.token = token;
            this.owner = owner;
            this.cancelTransfers = cancelTransfers;
        }

        @Override public void binderDied() {
            synchronized (WebSettings.this) {
                if (!liveSessions.remove(token, this)) return;
            }
            stop();
        }

        void stop() {
            if (owner != null) {
                try { owner.unlinkToDeath(this, 0); }
                catch (java.util.NoSuchElementException alreadyDead) { /* Already retired. */ }
            }
            network.revoke();
            cancelTransfers.run();
        }
    }

    boolean startLive(String token, IBinder owner, Runnable cancelTransfers) {
        java.util.List<LiveSession> legacy = new java.util.ArrayList<>();
        try {
            synchronized (this) {
                if (site != WebSite.GELBOORU || config == null || !config.enabled) return false;
                LiveSession existing = liveSessions.get(token);
                if (existing != null) return java.util.Objects.equals(existing.owner, owner);
                // Older Gallery versions passed no Binder and opened replacement sessions.
                // Retire those untracked slots so a previous installation cannot block a new one.
                liveSessions.values().removeIf(session -> session.owner == null && legacy.add(session));
                if (liveSessions.size() >= 2) return false;
                LiveSession opened = new LiveSession(token, owner, cancelTransfers);
                if (owner != null) {
                    try { owner.linkToDeath(opened, 0); }
                    catch (RemoteException alreadyDead) { return false; }
                }
                liveSessions.put(token, opened);
                return true;
            }
        } finally {
            for (LiveSession session : legacy) session.stop();
        }
    }

    boolean endLive(String token) {
        LiveSession ended;
        synchronized (this) { ended = liveSessions.remove(token); }
        if (ended == null) return false;
        ended.stop();
        return true;
    }

    synchronized Access access(String account, String token) {
        LiveSession session = liveSessions.get(token);
        WebNetwork selected = site == WebSite.GELBOORU ? (session == null ? null : session.network) : network;
        if (selected == null) throw new SecurityException("E_WEB_LIVE_CLIENT");
        if (config == null || !config.enabled) throw new SecurityException("E_WEB_DISABLED");
        if (account != null && !config.account.equals(account)) throw new SecurityException("E_WEB_ACCOUNT");
        return new Access(config, selected);
    }

    synchronized void enable(String user, String key, String expectedAccount) throws Exception {
        if (!user.matches("[1-9][0-9]{0,18}") || !key.matches("[A-Za-z0-9_-]{8,128}")) {
            throw new IllegalArgumentException("E_WEB_CREDENTIALS");
        }
        if (config != null && !config.user.isEmpty() && !config.user.equals(user)) {
            throw new IllegalArgumentException("E_WEB_ACCOUNT");
        }
        save(new Config(user, key, WebPolicy.bindAccount(site, user, expectedAccount), true));
    }

    synchronized void disable() throws Exception {
        if (config == null) save(new Config("", "", "", false));
        else save(new Config(config.user, "", config.account, false));
    }

    private void save(Config next) throws Exception {
        byte[] bytes = new JSONObject().put("user", next.user).put("key", next.key)
                .put("account", next.account).put("enabled", next.enabled).toString()
                .getBytes(StandardCharsets.UTF_8);
        try {
            store.put("settings", bytes);
            config = next;
        } finally {
            java.util.Arrays.fill(bytes, (byte) 0);
            if (network != null) network.revoke();
            for (LiveSession session : liveSessions.values()) session.stop();
            liveSessions.clear();
        }
    }
}
