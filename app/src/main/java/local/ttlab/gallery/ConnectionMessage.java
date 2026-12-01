package local.ttlab.gallery;

import android.content.Context;

import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Keeps connection decisions and stored download errors independent of display language. */
final class ConnectionMessage {
    private static final Pattern TELEGRAM_WAIT = Pattern.compile("\\bE_TELEGRAM_FLOOD_WAIT_([0-9]{1,9})\\b");
    private static final String STORED_PREFIX = "connection:";

    enum Reason {
        LOCAL_COPY(R.string.connection_local_copy),
        TELEGRAM_WAIT(0),
        TELEGRAM_LOGIN(R.string.connection_login),
        TELEGRAM_SETUP(R.string.connection_telegram_setup),
        TELEGRAM_CONSENT(R.string.connection_telegram_consent),
        TELEGRAM_ACCOUNT(R.string.connection_telegram_account),
        TELEGRAM_CHANGED(R.string.connection_telegram_changed),
        TELEGRAM_UNAVAILABLE(R.string.connection_telegram_unavailable),
        TELEGRAM_INSTALL(R.string.connection_telegram_install),
        TELEGRAM_UNMAPPED(R.string.connection_telegram_unmapped),
        TELEGRAM_SELECT(R.string.connection_telegram_select),
        TELEGRAM_RETRY(R.string.connection_telegram_retry),
        TATO_SELECT(R.string.connection_tato_select),
        TATO_LOGIN(R.string.connection_login),
        TATO_CONSENT(R.string.connection_tato_consent),
        TATO_ACCOUNT(R.string.connection_tato_account),
        TATO_INSTALL(R.string.connection_tato_install),
        TATO_RETRY(R.string.connection_tato_retry);

        final int message;
        Reason(int message) { this.message = message; }
    }

    static long telegramWaitSeconds(Throwable failure) {
        for (int depth = 0; failure != null && depth < 8; depth++, failure = failure.getCause()) {
            Matcher wait = TELEGRAM_WAIT.matcher(String.valueOf(failure.getMessage()));
            if (wait.find()) return Long.parseLong(wait.group(1));
        }
        return 0;
    }

    static String telegramWaitMessage(Context context, long seconds) {
        return context.getResources().getQuantityString(R.plurals.connection_telegram_wait,
                (int) Math.min(Integer.MAX_VALUE, seconds), seconds);
    }

    static String describe(Context context, Throwable error, String source) {
        return describeStored(context, store(error, source), source);
    }

    static String store(Throwable error, String source) {
        Reason reason = classify(error, source);
        return STORED_PREFIX + reason.name()
                + (reason == Reason.TELEGRAM_WAIT ? ":" + telegramWaitSeconds(error) : "");
    }

    static String describeStored(Context context, String value, String source) {
        if (value == null || !value.startsWith(STORED_PREFIX)) return value;
        String[] parts = value.substring(STORED_PREFIX.length()).split(":", 2);
        try {
            Reason reason = Reason.valueOf(parts[0]);
            if (reason == Reason.TELEGRAM_WAIT) {
                long wait = parts.length == 2 ? Long.parseLong(parts[1]) : 0;
                return wait > 0 ? telegramWaitMessage(context, wait) : context.getString(R.string.connection_telegram_retry);
            }
            switch (reason) {
                case TELEGRAM_LOGIN:
                case TELEGRAM_SETUP:
                case TELEGRAM_ACCOUNT:
                case TELEGRAM_UNMAPPED:
                case TELEGRAM_SELECT:
                    return context.getString(reason.message, context.getString(BuildConfig.ISOLATED_CLIENT
                            ? R.string.connection_telegram_settings : R.string.connection_telegram_connector));
                case TELEGRAM_INSTALL:
                    return context.getString(reason.message, context.getString(BuildConfig.ISOLATED_CLIENT
                            ? R.string.connection_sources_connector : R.string.connection_telegram_connector));
                case TATO_SELECT:
                case TATO_LOGIN:
                case TATO_INSTALL:
                    return context.getString(reason.message, context.getString(BuildConfig.ISOLATED_CLIENT
                            ? R.string.connection_sources_connector : R.string.connection_tato_connector));
                default:
                    return context.getString(reason.message);
            }
        } catch (IllegalArgumentException invalid) {
            return context.getString("telegram".equals(source)
                    ? R.string.connection_telegram_retry : R.string.connection_tato_retry);
        }
    }

    static Reason classify(Throwable error, String source) {
        if (SourceId.local(source)) return Reason.LOCAL_COPY;
        boolean telegram = "telegram".equals(source);
        if (telegram && telegramWaitSeconds(error) > 0) return Reason.TELEGRAM_WAIT;
        StringBuilder codes = new StringBuilder();
        for (int depth = 0; error != null && depth < 8; depth++, error = error.getCause()) {
            codes.append(error.getMessage()).append(' ');
        }
        String value = codes.toString();
        // Older connectors and backups can still return these Spanish error strings.
        boolean changedAccount = value.contains("E_SOURCE_ACCOUNT_CHANGED")
                || value.contains("otra cuenta") || value.contains("respaldo antiguo");
        boolean install = value.contains("Instala Conector");
        if (telegram) {
            if (value.contains("E_TELEGRAM_LOGIN_REQUIRED")) return Reason.TELEGRAM_LOGIN;
            if (value.contains("E_TELEGRAM_API_CONFIG") || value.contains("E_TELEGRAM_SETUP_REQUIRED")) return Reason.TELEGRAM_SETUP;
            if (value.contains("E_TELEGRAM_CONSENT_REQUIRED")) return Reason.TELEGRAM_CONSENT;
            if (changedAccount) return Reason.TELEGRAM_ACCOUNT;
            if (value.contains("E_MEDIA_CHANGED")) return Reason.TELEGRAM_CHANGED;
            if (value.contains("E_TELEGRAM_MEDIA_UNAVAILABLE") || value.contains("E_TELEGRAM_PROTECTED_CONTENT")) return Reason.TELEGRAM_UNAVAILABLE;
            if (install || value.contains("E_TELEGRAM_ENGINE_UNAVAILABLE") || value.contains("E_ISOLATED_CONNECTOR")) return Reason.TELEGRAM_INSTALL;
            if (value.contains("E_TELEGRAM_UNMAPPED_PEER")) return Reason.TELEGRAM_UNMAPPED;
            if (value.contains("E_TELEGRAM_NOT_SELECTED") || value.contains("E_TELEGRAM_CHAT_NOT_SELECTED")) return Reason.TELEGRAM_SELECT;
            return Reason.TELEGRAM_RETRY;
        }
        if (value.contains("E_ACCOUNT_SELECTION")) return Reason.TATO_SELECT;
        if (value.contains("E_LOGGED_OUT")) return Reason.TATO_LOGIN;
        if (value.contains("E_TATO_CONSENT_REQUIRED") || value.contains("E_TATO_BINDING")
                || value.contains("E_OWNER_CONSENT_REQUIRED") || value.contains("E_OWNER_BINDING")
                || value.contains("Autoriza primero")) return Reason.TATO_CONSENT;
        if (changedAccount) return Reason.TATO_ACCOUNT;
        if (install) return Reason.TATO_INSTALL;
        return Reason.TATO_RETRY;
    }
}
