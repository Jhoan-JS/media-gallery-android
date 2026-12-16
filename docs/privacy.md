# Privacy

## What stays on your phone

The catalog is a SQLCipher database. Gallery encrypts cached media and
offline copies in AES-GCM chunks and keeps its device keys in Android
Keystore. Imports create an encrypted copy and leave the original file
where you picked it. Gallery disables Android app backups and uses
`FLAG_SECURE` on private screens.

[Desktop mode](desktop.md) lets one paired scrcpy display browse the libraries
you have configured, including web sources. Confirm the session on the phone
only if you trust the computer. It can record media, searches and dialogs
shown there. Manage the PIN, connections, backups and strict mode on the
phone. Strict mode disables desktop sharing. Desktop navigation and playback
positions are local to the device and separate from the phone's positions.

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

Use **Settings → Encrypted backup** in each library to export to local storage.
Choose a new file in Downloads or internal storage. Keep the `.partial`
suffix if you change its name. Gallery renames the file to `.ttbackup`
after it finishes writing and syncing the encrypted archive. A cancelled
export or a name conflict may leave a draft. Keep your previous working
backup until you verify the new one.

Backups use
AES-GCM and a separate passphrase derived with PBKDF2-HMAC-SHA256 (210,000
iterations with a random salt). They include organization, selected covers,
chat folders, and pinned chats. Keep the backup and its passphrase
somewhere you can reach if you lose your phone.

- A Tato backup also includes the saved video lists, browsing position and
  playback progress for Erome and Pornhub. It carries the original PIN
  verifier. Restore it before setting a PIN on a fresh installation.
- Restore local files, Telegram and web libraries after you unlock the
  destination PIN. Those backups leave that PIN in place.
- Web backups include named searches and startup tags. Gelbooru keeps
  browsing results in memory. Rule34 backups can include catalog entries
  and available previews even when you have not marked them as favorites.
  If the destination already has conflicting searches or startup tags,
  Gallery stops the restore and keeps the destination unchanged.

On restore, Gallery checks the archive and encrypts the restored data with
keys on the destination. Close and reopen Gallery to apply the prepared
restore. Use the updated app to open backups with saved web settings or
video lists. Set up source authorization again on that device.
The import leaves your original files where they were.
