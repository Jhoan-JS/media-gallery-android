package local.ttlab.gallery;

/** Keys inside each source's encrypted preferences and viewport database. */
final class DesktopNavigation {
    static final String PREFIX = "desktop:";

    private DesktopNavigation() {}

    static String key(boolean desktop, String key) {
        return desktop ? PREFIX + key : key;
    }
}
