# Media Gallery for Android

I built this gallery because I wanted to watch a video from a big chat without
downloading the whole chat first. I also wanted the library and the files I
save for offline use to stay on my phone.

You can use the gallery for files you already have, or connect it to Tato,
Telegram, Gelbooru, or Rule34.xxx. Pick a video and play it on demand. Save the
ones you want to keep offline, then find them again by chat, album, or tag.

## Get started

The [current GitHub release][release] has Gallery **2.34** and Sources Connector
**3.3** for **ARM64 phones and tablets on Android 12L or later**. Gallery
follows your device language in English or Spanish. The steps below use the
English labels. On a Spanish device, the Sources tab is labeled **Fuentes**.

1. Download [Gallery](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.34-sources-v3.3/MediaGallery-2.34-arm64-v8a.apk). For online sources, also download and install [Conector de fuentes](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.34-sources-v3.3/ConectorFuentes-3.3-arm64-v8a.apk) first. You can check both files against [SHA256SUMS.txt](https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.34-sources-v3.3/SHA256SUMS.txt).
2. Install the gallery in the same Android user as the connector. Open the gallery and set a PIN.
3. For files on your phone, choose **On this device → Import files**. For an online library, open **Sources** and choose **Set up connection** under the source you want.

Install updates over the existing production APKs to keep your library. If
you're coming from an older lab build, export an encrypted backup and keep its
passphrase before uninstalling anything. Those builds used a different signer,
and the migration between them still needs testing.

## Choose a source

| Source | What you need |
| --- | --- |
| Local files | Gallery alone. It makes an encrypted copy of the files you pick and leaves the originals where they are. |
| Tato | Sign in to your account in **Conector de fuentes**. In Gallery, go to **Sources → Tato → Set up connection → Authorize connection** and review the account. Main and secondary Android users keep separate libraries and sessions. |
| Telegram | Sign in from Gallery and choose which chats to share. You'll need your own Telegram API ID and hash. [Telegram setup](telegram/README.md) |
| Gelbooru and Rule34.xxx | Turn on each site separately from **Sources**. [Web setup and what each site supports](webconnector/README.md) |

## What works without an account

You can import media, watch it, organize it, and create encrypted backups.
The gallery remembers where you were in the grid and where you left off in a
video. Favorites, Watch later, albums, tags, and bookmarks are stored locally.
For connected chat libraries you can also pin chats and organize them into
folders. Offline copies are under **Downloads**.

## Build and contribute

The [build guide](docs/build.md) has the Windows setup, commands for building
the gallery and connectors, and optional steps for visual search. See
[Contributing](CONTRIBUTING.md) if you want to send a fix or report a problem.

## Privacy

Gallery has no Android Internet permission. The connector makes network
requests for the sources you turn on. Gallery keeps its catalog and offline
copies in encrypted storage. Strict mode uses a separate vault passphrase
and supports optional fingerprint unlock. See [what stays on the phone and what each
source can see](docs/privacy.md).

## License

My code is [MIT licensed](LICENSE). Dependencies, artwork and model assets
keep their own terms where applicable, as does the Tato runtime bundled with
the separately distributed connector. See [license scope](LICENSE_STATUS.md)
and the [third-party notices](THIRD_PARTY_NOTICES.md). This project is
independent of Tato and Telegram.

[release]: https://github.com/Jhoan-JS/media-gallery-android/releases/tag/gallery-v2.34-sources-v3.3
