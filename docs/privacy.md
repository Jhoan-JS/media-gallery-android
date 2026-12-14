# Privacy

## What stays on your phone

The catalog is a SQLCipher database. Gallery encrypts cached media and
offline copies in AES-GCM chunks and keeps its device keys in Android
Keystore. Imports create an encrypted copy and leave the original file
where you picked it. Gallery disables Android app backups and uses
`FLAG_SECURE` on private screens.

[Desktop mode](desktop.md) allows a temporary screen-sharing session for one
library on a scrcpy display. It requires confirmation on the phone and is
unavailable in strict mode. The computer can record anything shown there.
PIN, connection setup, and settings windows keep their capture protection.

In standard mode, the PIN and optional biometrics lock the interface.
Gallery can still access the storage key to finish downloads after you
leave the screen. The system lock and the integrity of Android matter.
An attacker with control of the OS or the app's process can see data that
the app is using.

## Strict mode

In Gallery 2.32 and later, open **Settings → Strict mode** to set a separate
passphrase. The first unlock adds another layer of authenticated encryption
to stored media, preferences, and catalog keys. Gallery wraps a random vault
key with your passphrase using PBKDF2-HMAC-SHA256 and a random salt (600,000
iterations), then protects that record with Android Keystore. If conversion
is interrupted, it resumes the next time you unlock.

Gallery closes the vault when you leave the app, turn off the screen, or
lock it from Settings. In-progress downloads are saved in the queue and can
be resumed after unlocking. Returning to standard mode restores the PIN
and background task behavior.

Gallery 2.33 adds optional fingerprint unlock. It starts off. To turn it
on, confirm your phrase and then use Android's strong biometric prompt.
The biometric key can open only the current vault and Android authorizes
each use. If you enroll a new biometric in Android, enter your phrase and
enable fingerprint unlock again. Returning to standard mode takes your
phrase too.

Keep the strict passphrase and a separate encrypted backup. There is no
recovery for a forgotten strict passphrase.

## What the sources see

Gallery has no Android Internet permission. The companion makes requests for
the accounts and websites you enable. The local connection checks the app
signature, package, Android user, and account grant.

- **Telegram.** The connector starts a separate Telegram session. Selecting chats limits what the gallery can read. Authorize again when you change the selection. Opening media can report reads or views to Telegram. Secret, ephemeral, and protected content is excluded.
- **Web.** The site receives your search and its CDN receives media requests. Gelbooru keeps its feed and media in memory for the session. Startup tags and saved searches can stay in encrypted storage.
- **Tato.** The companion uses the account you review and authorize in the current Android user. Gallery talks to its local read interface. The distributed Sources Connector includes a third-party runtime under its own terms.

Standalone companions keep their sessions and settings in their own app
storage. The [isolated configuration](build.md#isolated-sources) keeps
Telegram and Web credentials in Gallery and sends network requests through
the companion's restricted socket service.

## Visual search

Gallery analyzes available Tato media on your phone with ONNX Runtime.
The model files are prepared at build time. Images, their metadata, and
your text queries stay on the device during analysis. See the [build
guide](build.md#optional-visual-models) for model setup.

## Encrypted backups

Use **Settings → Encrypted backup** to export to local storage. Backups use
AES-GCM and a separate passphrase derived with PBKDF2-HMAC-SHA256 (210,000
iterations with a random salt). They include organization, selected covers,
chat folders, and pinned chats. Keep the backup and its passphrase
somewhere you can reach if you lose your phone.

On restore, Gallery checks the archive and encrypts the restored data with
keys on the destination. Set up source authorization again on that device.
The import leaves your original files where they were.
