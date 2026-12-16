# Test notes

The checks here apply to the listed versions. Emulator tests use synthetic
media and test accounts or no account, depending on the check. Live service
behavior and performance on a phone need their own checks.

## Multi-library desktop session

The local ARM64 phone test builds are Gallery 2.45 (code 47, Lite and Full)
and Sources Connector 3.13 (code 30089). All three passed APK v3 signature
and 16 KiB alignment verification with the previous production certificate.
Both Gallery editions passed 125 tests and release Lint. Neither requests
Internet access. The combined connector retains the 3.12 native libraries
and third-party runtime. Its manifest advertises desktop playback and its
updated worker DEX contains the player. Physical phone testing is pending.

On December 16, 2026 the Lite debug app ran on an offline Android API 37
x86_64 emulator with scrcpy 5.1 and a 1280 × 720 virtual display. One phone
confirmation allowed switching between the local library, Telegram, Tato
and Rule34. The desktop showed the oldest items first while the phone kept
the newest first. After a restart and a new pairing, the desktop retained
its order. A synthetic MP4 played and its thumbnail appeared again when
returning to the grid with Esc. Turning the phone screen off closed the
desktop window.

The Android recovery checks passed all 24 phases, including separate
viewport offsets and playback progress for synthetic Telegram and Tato
records. The Gallery, Telegram and Web suites passed 125, 35 and 19 tests
respectively. The Telegram suite includes the Web tests. Full and Lite
passed release Lint with warnings.

Live downloads, real account streaming and playback in the external
desktop-aware site player remain unverified. The published 3.12 connector
does not implement the desktop player handshake.

## Recovery and connector changes after 2.44

Local checks on December 15, 2026 used a debug test app on an x86_64
Android API 37 emulator with 16 KiB pages and airplane mode enabled.

- The 119 Gallery tests passed in both Lite and Full configurations.
  All 33 Telegram module tests passed, including the 17 shared Web tests.
  The Web module also passed those 17 independently. The five viewer
  script tests, Go module verification, Go tests and Go vet passed.
- Release Lint completed with warnings in both Gallery configurations
  and both connector modules. The player uses the platform back callback
  on API 33 and newer. The legacy override is retained for API 31 and 32
  with a method-specific Lint suppression.
- The local ARM64 Lite release build was unsigned and lacked the Internet
  permission. The connector Java checks used an existing engine AAR.
- Recovery checked local media, Telegram, Tato, Rule34, Gelbooru and a
  simulated pending Gelbooru restore from 2.44. Separate processes exported,
  staged, published and opened each library in strict mode. The tests
  checked the PIN, media bytes, custom cover, pinned chat, saved searches
  and video progress where applicable.
- A separate test app exercised the export writer against the Android
  Downloads picker. A successful export changed the draft extension to
  `.ttbackup`. A second export with the same name left a draft and the
  original file retained its SHA-256 digest.

No production signing, live accounts, migration between physical devices,
real biometric enrollment or scrcpy session was part of these checks.
Telegram cancellation tests exercised the Java queue and Go client separately.
Playback after cancellation through a live connector still needs device QA.

## Gallery 2.42 Lite and Full

Both production APKs passed the Gallery unit tests and release lint.
Both carry the same package, version code, and signing certificate. The Lite
APK omits the visual model files and native ONNX libraries. Full carries the
same model payload as 2.41. Neither APK requests Android Internet permission.

In an offline ARM64-capable emulator, updating from 2.41 to Lite and switching
between Lite and Full in both directions kept the existing PIN and a playable
imported MP4. Both editions reached the provider in the same installed Sources
Connector 3.11. This check used the local IPC and a synthetic video.

## Gallery 2.34 localization

The Gallery release build and Lint passed. The Gallery, Telegram, and Web
unit test tasks passed. Resource checks covered English and Spanish
strings, plurals, and format placeholders. On an offline Android emulator,
switching the device language changed the Gallery interface while keeping
the test library's PIN. The signed Gallery update installed in place.
The Telegram and Web setup screens and the Tato authorization screen
each showed English and Spanish when the device language changed.

## Gallery 2.33 and strict mode

- The Android build and release Lint completed. All 100 Gallery unit tests passed.
- The existing PIN and saved media worked after updating a test library to 2.33. Enabling strict mode required the phrase, and leaving Gallery locked the vault.
- Biometric unlock started off in the emulator. A wrong phrase was rejected during setup. The right phrase and fingerprint enabled it, and the fingerprint opened the vault after restarting the app.
- After a second fingerprint was added in Android, the old biometric key was rejected. Opening with the phrase and enabling fingerprint unlock again made the new fingerprint work.
- The saved test MP4 and its catalog record survived. The copied ciphertext rejected an unrelated AES key.

The Gallery 2.32 checks also covered locking on screen-off, continuing an
encrypted backup after using the system file picker, and returning to the
original PIN when strict mode was turned off. These checks used an emulator.

## Gallery 2.31 and Sources Connector 3.2

Both production-signed APKs installed in a clean secondary Android user.
Gallery reached the Tato account authorization screen and the provider
denied reads before a grant. The Telegram and Web checks used synthetic
data and an offline emulator. Live Tato sign-in in a secondary Android user
was outside this release test.

## Telegram Connector 1.2

The chat selector was checked with synthetic lists of private groups,
channels, and archived chats. The cases included inaccessible or protected
entries, cursor progress, and a page of 100 dialogs. Go verification, tests,
and the host build passed, as did 93 Gallery tests, five connector tests, and
release Lint for both apps. The ARM64 connector used the production signer
and had 16 KiB alignment.

## Gallery 2.18 and Telegram Connector 1.1

These checks were recorded on November 24, 2026.

| Check | Result |
| --- | --- |
| Java tests | 93 Gallery tests and five connector tests passed. |
| Go | `go mod verify`, `go test ./...`, and `go build ./...` passed. |
| Android builds | Debug and release builds passed. The engine built for ARM64 and x86_64 with 16 KiB ELF load alignment. |
| Release Lint | Gallery had 91 warnings and the connector had 12. Both had zero errors. |
| Release APKs | Both used the same production certificate and installed on a clean API 37 emulator with 16 KiB pages and ARM64 translation. |
| Local library | The PIN still worked after a same-signer update and restart. A synthetic PNG and MP4 imported, opened, and stayed in the library. |
| Source setup | Telegram reached the API credential screen. The emulator was offline and had no service account. |

The merged Gallery manifest had no Internet permission and disabled app
backup and cleartext traffic. The checks also covered bundled dependency
notices, local path removal from the Go binaries, and a model preparation
test with mocked downloads.

See the [2.18 release notes](docs/releases/2.18.md) for package details.
Physical ARM64 playback performance, large real libraries, live Telegram
sign-in, and migration from the older lab signer were outside those checks.
