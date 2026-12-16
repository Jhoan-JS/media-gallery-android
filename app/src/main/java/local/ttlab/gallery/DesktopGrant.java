package local.ttlab.gallery;

final class DesktopGrant {
    final String token, source;
    final int displayId;
    private final long expiresAt;

    DesktopGrant(String token, String source, int displayId, long expiresAt) {
        this.token = token;
        this.source = source;
        this.displayId = displayId;
        this.expiresAt = expiresAt;
    }

    static boolean supportsSource(String source) {
        return "local".equals(source) || "tato".equals(source) || "telegram".equals(source) || SourceId.web(source);
    }

    boolean allows(String requested, String library, int display, long now) {
        return displayId > 0 && displayId == display && now < expiresAt
                && supportsSource(source) && supportsSource(library) && token.equals(requested);
    }
}
