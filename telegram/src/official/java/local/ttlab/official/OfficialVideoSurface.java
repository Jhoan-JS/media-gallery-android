package local.ttlab.official;

import android.app.Activity;
import android.view.View;

public interface OfficialVideoSurface {
    interface Events {
        void fullscreen(boolean active);
        void failed();
    }

    void start(Activity activity, String page, Events events);
    View view();
    void exitFullscreen();
    void close();
}
