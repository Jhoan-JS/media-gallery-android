package local.ttlab.official;

import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.res.loader.ResourcesLoader;
import android.content.res.loader.ResourcesProvider;
import android.os.ParcelFileDescriptor;
import dalvik.system.InMemoryDexClassLoader;
import java.io.DataInputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

public final class GeckoPayload {
    private static final String CODE = "assets/official-gecko-code/";
    private static ResourcesLoader resources;
    private static ClassLoader gecko;

    private GeckoPayload() {}

    public static synchronized ClassLoader loader(ApplicationInfo app, ClassLoader host) throws IOException {
        if (gecko != null) return gecko;
        List<ByteBuffer> code = new ArrayList<>();
        try (ZipFile apk = new ZipFile(app.sourceDir)) {
            for (int i = 1; i <= 10; i++) {
                String dex = CODE + (i == 1 ? "classes.dex" : "classes" + i + ".dex");
                ZipEntry entry = apk.getEntry(dex);
                if (entry == null) break;
                if (entry.getSize() < 1 || entry.getSize() > 20_000_000) throw new IOException("Invalid video engine");
                byte[] bytes = new byte[(int) entry.getSize()];
                try (DataInputStream in = new DataInputStream(apk.getInputStream(entry))) {
                    in.readFully(bytes);
                }
                ByteBuffer dexBuffer = ByteBuffer.allocateDirect(bytes.length);
                dexBuffer.put(bytes).flip();
                code.add(dexBuffer);
            }
        }
        if (code.isEmpty()) return host;
        // The browser uses its own AndroidX and Kotlin. Only the player interface crosses the loader boundary.
        ClassLoader parent = new ClassLoader(host.getParent()) {
            @Override protected Class<?> loadClass(String name, boolean resolve) throws ClassNotFoundException {
                if (name.equals(OfficialVideoSurface.class.getName())
                        || name.equals(OfficialVideoSurface.Events.class.getName())) return host.loadClass(name);
                return super.loadClass(name, resolve);
            }
        };
        String libraries = app.sourceDir + "!/lib/arm64-v8a" + File.pathSeparator + app.nativeLibraryDir;
        gecko = new InMemoryDexClassLoader(code.toArray(new ByteBuffer[0]), libraries, parent);
        return gecko;
    }

    public static synchronized void addResources(Context context) throws IOException {
        if (resources == null) {
            Context app = context.getApplicationContext();
            File file = File.createTempFile("official-video-res", ".apk", app.getCodeCacheDir());
            try {
                try (InputStream input = app.getAssets().open("official-gecko-res.apk");
                        FileOutputStream out = new FileOutputStream(file)) {
                    android.os.FileUtils.copy(input, out);
                }
                try (ParcelFileDescriptor fd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)) {
                    ResourcesLoader resourceLoader = new ResourcesLoader();
                    resourceLoader.addProvider(ResourcesProvider.loadFromApk(fd));
                    resources = resourceLoader;
                    app.getResources().addLoaders(resources);
                }
            } finally {
                file.delete();
            }
        }
        if (context.getResources() != context.getApplicationContext().getResources()) {
            context.getResources().addLoaders(resources);
        }
    }
}
