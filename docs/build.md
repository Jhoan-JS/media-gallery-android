# Build from source

## Quick build

On Windows, install JDK 21, Gradle 9.1.0, Android SDK 36 and Build Tools 36.0.0.
Set `JAVA_HOME` and `ANDROID_HOME` and put Gradle on your PATH. From the
repository root, run:

~~~powershell
./build.ps1 -GalleryOnly
~~~

This creates a disposable debug signer, runs the Gallery tests, and writes the
ARM64 Lite APK to `app/build/outputs/apk/debug/app-debug.apk`. You can import
local files without any service accounts or connector. Use a separate emulator
or Android user for testing.

The [Android workflow](https://github.com/Jhoan-JS/media-gallery-android/actions/workflows/android.yml)
runs this build, the viewer script tests, and the public source check.

## Recovery regression checks

After the quick build, start a disposable x86_64 Android emulator and use
its serial number in the second command. The test uses a separate package
and synthetic libraries. It needs no source accounts.

~~~powershell
gradle -PisolatedClient -PliteEdition -PuiQaAbi=x86_64 '-PqaApplicationId=local.ttlab.gallery.recoveryqa' :app:assembleDebug :app:assembleDebugAndroidTest
./tools/check_recovery.ps1 -Serial emulator-5554 -Adb "$env:ANDROID_HOME/platform-tools/adb.exe"
~~~

Each phase runs in a new process to exercise publication and strict unlock
after a restart. The checks include a pending Gelbooru restore from the
previous format, saved searches, an imported PNG, chat pins, covers and
saved video progress. The source and destination use separate directories
on the same emulator. Test migration between devices separately.

## Tools

The scripts run in Windows PowerShell. Install these tools and set
`JAVA_HOME` and `ANDROID_HOME` before building.

| Tool | Version |
| --- | --- |
| JDK | 21 |
| Gradle | 9.1.0 |
| Android SDK and Build Tools | SDK 36 and Build Tools 36.0.0 |
| Android NDK | 28.2.13676358 for the Telegram engine |
| Go | 1.27.4 for the Telegram engine |
| Python | 3.11 or later for model preparation and the source check |

The project declares Android Gradle Plugin 9.0.1. The Telegram engine script
downloads the pinned Go SDK and checks its SHA-256. Set `TATO_GO_HOME` if you've
already installed that version. You can build with public dependencies and
an emulator. Service accounts are only needed when connecting to a live source.

## Build the gallery and connectors

From the repository root, run the following with Gradle on your path. You can
also pass the full path to `gradle.bat`.

~~~powershell
./build.ps1 -Gradle gradle
~~~

This builds the Go engine for ARM64 and x86_64, runs the Android unit tests
and release Lint, and assembles debug and unsigned release APKs. Engine
versions, checksums, and license notices live in `telegram/engine`. The
binary build uses `-trimpath` and omits Go runtime module metadata containing
local paths.

The default APK ABI is `arm64-v8a`. For an x86_64 emulator, prepare the engine
and set the ABI on both Gallery and Telegram.

~~~powershell
gradle :app:assembleDebug :telegram:assembleDebug -PuiQaAbi=x86_64
~~~

These builds require Android 12 or later (API 31). Use ARM64 or x86_64.
The published Gallery requires Android 12 or later on ARM64. The Sources
Connector needs Android 12L or later.

| Component | APK output directory |
| --- | --- |
| Gallery | `app/build/outputs/apk/` |
| Telegram | `telegram/build/outputs/apk/` |
| Standalone Web Connector | `webconnector/build/outputs/apk/` |

The root script creates a disposable debug signer in `.qa`. Use it for local
tests. Keep the gallery and its companion on the same signer in the same
Android user. Install the test builds in an emulator so you can keep your
production installation and its data separate.

## Optional visual models

If you want visual search, prepare the models before assembling the gallery.

~~~powershell
python tools/prepare_semantic.py
python -m pip install numpy onnxruntime tokenizers
python tools/prepare_semantic.py --topics
~~~

The script downloads the pinned weights, verifies the hashes, and generates
topic vectors. The models are built into the APK and run on the phone.
Browsing, playback, and organization also work in a build without these
models. Visual search currently applies to the Tato library.

## Full and Lite editions

Full includes local visual analysis when you prepare the models above. Build the
ARM64 Gallery with `gradle :app:assembleRelease -PisolatedClient`. Use a
separate build output when preparing both editions.

~~~powershell
gradle :app:assembleRelease -PisolatedClient -PliteEdition
~~~

Lite leaves out the visual models and their native inference runtime. It still
imports and plays local media and can connect to the same Sources Connector.
Both editions use the same Android package. When signed with the same
certificate, you can switch editions by installing one over the other at the
same version or a newer one. Keep the existing installation to retain its
library and source authorization.

## Isolated sources

The isolated build puts Telegram and Web setup under **Fuentes** in Gallery.
Gallery stores the sessions and site credentials in encrypted app storage.
A worker processes requests through the companion's network service.

To build Gallery and the open-source worker for an ARM64 test device, run
these commands and sign the two outputs with the same test identity.

~~~powershell
./telegram/build-engine.ps1 -IsolatedWorker
$engine = (Resolve-Path .qa/tg-tools/isolated-tgengine-arm64.aar).Path
gradle :telegram:assembleRelease -PisolatedWorker "-PisolatedEngineAar=$engine"
gradle :app:assembleRelease -PisolatedClient -PqaIsolatedHost=local.ttlab.telegram
~~~

The isolated worker uses the `local.ttlab.telegram` package. Use a test
Android user to avoid replacing an existing standalone connector. Enter
your accounts again when moving from a standalone build. Its sessions and
keys belong to that installation. The [Tato
interface](../connectors/tato/README.md) describes the separate authorized
Tato provider.

## Release signing

Gradle produces unsigned release APKs. Use a persistent signing identity
for APKs you intend to distribute together. Keep the signing files and
passwords private. Align each APK with Android's `zipalign` before signing,
then check the certificate and record its SHA-256 checksum.

~~~powershell
apksigner verify --verbose --print-certs MediaGallery.apk
apksigner verify --verbose --print-certs SourcesConnector.apk
Get-FileHash -Algorithm SHA256 MediaGallery.apk,SourcesConnector.apk
~~~

Android updates require the same package and signer. The old lab builds
used a different certificate. Make an encrypted backup and keep its
passphrase before planning a move between signers.

## Checks

After preparing the engine, run the unit tests and source check from the root.

~~~powershell
./build.ps1 -Gradle gradle -TestsOnly
python tools/check_publication.py
~~~

Run these from `telegram/engine` to check the Go code on its own.

~~~powershell
go mod verify
go test ./...
go build ./...
~~~

[Validation](../VALIDATION.md) lists the Android, packaging, and emulator
checks already run on specific versions.
