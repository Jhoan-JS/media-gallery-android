# Media Gallery for Android

I built this gallery because I wanted to watch a video from a big chat without
downloading the whole chat first. I also wanted the library and the files I
save for offline use to stay on my phone.

You can use the gallery for files you already have, or connect it to Tato,
Telegram, Gelbooru, or Rule34.xxx. Pick a video and play it on demand. Save the
ones you want to keep offline, then find them again by chat, album, or tag.

## Get started

The [current GitHub release][release] has Gallery **2.31** and Sources Connector
**3.2** for **ARM64 phones and tablets on Android 12L or later**. The app is in
Spanish, so the menu names below match the ones on your phone.

1. Download [Gallery](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.31-sources-v3.2/MediaGallery-2.31-arm64-v8a.apk). For online sources, also download and install [Conector de fuentes](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.31-sources-v3.2/ConectorFuentes-3.2-arm64-v8a.apk) first. You can check both files against [SHA256SUMS.txt](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.31-sources-v3.2/SHA256SUMS.txt).
2. Install the gallery in the same Android user as the connector. Open the gallery and set a PIN.
3. For files on your phone, choose **Archivos propios → Importar**. For an online library, open **Fuentes** and choose **Configurar conexión** under the source you want.

Install updates over the existing production APKs to keep your library. If
you're coming from an older lab build, export an encrypted backup and keep its
passphrase before uninstalling anything. Those builds used a different signer,
and the migration between them still needs testing.

## Choose a source

| Source | What you need |
| --- | --- |
| Local files | Gallery alone. It makes an encrypted copy of the files you pick and leaves the originals where they are. |
| Tato | Sign in to your account in **Conector de fuentes**. In Gallery, go to **Fuentes → Tato → Configurar conexión → Autorizar conexión** and review the account. Main and secondary Android users keep separate libraries and sessions. |
| Telegram | Sign in from Gallery and choose which chats to share. You'll need your own Telegram API ID and hash. [Telegram setup](telegram/README.md) |
| Gelbooru and Rule34.xxx | Turn on each site separately from **Fuentes**. [Web setup and what each site supports](webconnector/README.md) |

## What works without an account

You can import media, watch it, organize it, and create encrypted backups.
The gallery remembers where you were in the grid and where you left off in a
video. Favorites, Watch later, albums, tags, and bookmarks are stored locally.
For connected chat libraries you can also pin chats and organize them into
folders. Downloads live under **Descargas**.

## Build and contribute

The current source includes Gallery **2.34** in the isolated configuration.
Gallery and the Telegram and Web setup screens follow your device language.
They use Spanish on Spanish devices and English by default. The source also
includes strict mode with optional fingerprint unlock. The release above is
the signed **2.31** download.

The [build guide](docs/build.md) has the Windows setup, commands for building
the gallery and connectors, and optional steps for visual search. See
[Contributing](CONTRIBUTING.md) if you want to send a fix or report a problem.

## Privacy

Gallery has no Android Internet permission. The connector makes network
requests for the sources you turn on. Gallery keeps its catalog and offline
copies in encrypted storage. See [what stays on the phone and what each
source can see](docs/privacy.md).

## License

My code is [MIT licensed](LICENSE). Dependencies, artwork and model assets
keep their own terms where applicable, as does the Tato runtime bundled with
the separately distributed connector. See [license scope](LICENSE_STATUS.md)
and the [third-party notices](THIRD_PARTY_NOTICES.md). This project is
independent of Tato and Telegram.

[release]: https://github.com/Jhoan-JS/media-gallery-android/releases/tag/gallery-v2.31-sources-v3.2
