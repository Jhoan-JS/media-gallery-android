# Media Gallery for Android

I built this gallery because I wanted to watch a video from a big chat without
downloading the whole chat first. I also wanted the library and the files I
save for offline use to stay on my phone.

[Download Gallery][release] · [Watch the demo][demo]

You can use the gallery for files you already have, or connect it to Tato,
Telegram, and supported websites. Pick a video and play it on demand. Save
what you want to keep offline, then find it again by chat, album, or tag.

<p>
  <img src="https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.42-sources-v3.11/library.png" width="240" alt="Local library with sample photos and a video">
  <img src="https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.42-sources-v3.11/player.png" width="240" alt="In-app video player with playback controls">
  <img src="https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.42-sources-v3.11/offline.png" width="240" alt="A sample video marked for later in the offline library">
</p>

## Get started

Gallery runs on **ARM64 phones and tablets on Android 12 or later**. It
follows your device language in English or Spanish. The steps below use the
English labels. On a Spanish device, the Sources tab is labeled **Fuentes**.

1. Open the [latest GitHub release][release] and choose **Lite** for a smaller
   download or **Full** for on-device visual analysis. The release page lists
   the compatible Sources Connector and SHA-256 checksums.
2. Install Gallery, open it, and set a PIN. Choose **On this device → Import files**
   to try it with a photo or video from your phone.
3. For an online library, install the Sources Connector in the same Android user
   and open **Sources**. The connector requires Android 12L or later.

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
| Erome and Pornhub | Open the site from **Sources** to browse its public catalogue and play available videos in the app. |

## What works without an account

You can import media, watch it, organize it, and create encrypted backups.
The gallery remembers where you were in the grid and where you left off in a
video. Favorites, Watch later, albums, tags, and bookmarks are stored locally.
For connected chat libraries you can also pin chats and organize them into
folders. Downloaded chat media is under **Downloads**. Imported files are
already available offline under **On this device**.

## Build and contribute

On Windows, `./build.ps1 -GalleryOnly` builds a Lite test APK and runs the Gallery
tests. The [build guide](docs/build.md#quick-build) lists the tools and the
commands for connectors. See [Contributing](CONTRIBUTING.md) to send a fix or
report a problem.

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

[release]: https://github.com/Jhoan-JS/media-gallery-android/releases/latest
[demo]: https://github.com/Jhoan-JS/media-gallery-android/releases/download/gallery-v2.42-sources-v3.11/MediaGallery-demo.mp4
