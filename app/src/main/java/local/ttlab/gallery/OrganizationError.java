package local.ttlab.gallery;

import android.content.Context;

/** Expected organization errors carry a message resource for the active screen. */
final class OrganizationError extends IllegalArgumentException {
    private final int resource;
    private final Object[] arguments;

    OrganizationError(int resource,Object... arguments) {
        this.resource=resource;
        this.arguments=arguments;
    }

    static final class State extends IllegalStateException {
        private final int resource;
        private final Object[] arguments;

        State(int resource,Object... arguments) {
            this.resource=resource;
            this.arguments=arguments;
        }
    }

    static String message(Context context,Exception error,int fallback) {
        if(error instanceof OrganizationError) {
            OrganizationError expected=(OrganizationError)error;
            return context.getString(expected.resource,expected.arguments);
        }
        if(error instanceof State) {
            State expected=(State)error;
            return context.getString(expected.resource,expected.arguments);
        }
        return context.getString(fallback);
    }
}
