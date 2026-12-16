# What is in this repository

- `app/` builds the Gallery, including its viewer, encrypted storage, local imports, and tests.
- `telegram/` contains the Telegram Android companion and its Go engine. It also builds the isolated Telegram and Web worker.
- `webconnector/` contains the standalone Web app and shared web transport.
- `connector-ui/` holds the English and Spanish text shared by the Telegram and Web setup screens.
- `isolated/` defines the Android interfaces used by the isolated worker.
- `connectors/tato/` documents the local provider that Gallery talks to for Tato.
- `desktop/` is the native Windows/Linux Gallery Lite Rust workspace (egui shell and connector stubs). Build outputs stay untracked.
- `tools/` has the scripts for preparing public models and checking which files can go into the repository.
- `licenses/` holds the upstream notices.

The [build guide](build.md) covers what you can compile here. The [Tato
interface guide](../connectors/tato/README.md) describes what a compatible
connector has to provide. The official project [releases](https://github.com/Jhoan-JS/media-gallery-android/releases)
include signed APKs and SHA-256 checksums. Sources Connector includes a
third-party Tato runtime under its own terms. The Tato client files and
patches are outside this source tree.

The model script downloads weights from pinned public sources and prepares any
needed vectors locally. The [model
manifest](../app/src/main/assets/ml/semantic/PROVENANCE.json) lists the sources,
licenses, and hashes. The [source manifest](../SOURCE_MANIFEST.json) records the
original source file hashes.

Keep private signing material, credentials, sessions, databases, logs,
backups, and media out of Git. See [Validation](../VALIDATION.md) for the
checks carried out on the builds.
