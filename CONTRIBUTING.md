# Contributing

If you spot a bug, [open a report](https://github.com/Jhoan-JS/media-gallery-android/issues/new?template=bug.yml)
with the app version, Android version, source, and the
steps that led to it. A synthetic image or video is enough when the file
matters. Keep API keys, account identifiers, session files, and private media
out of issues and pull requests. Use the [security policy](SECURITY.md) if
the report needs to stay private.

For changes to Gallery, start with the [quick build](docs/build.md#quick-build).
It builds a Lite debug APK and runs the Gallery tests. You can also browse
the [first issues](https://github.com/Jhoan-JS/media-gallery-android/labels/good%20first%20issue).
If you're working on the connectors, prepare the Telegram engine and run
these checks from the repository root.

~~~powershell
./build.ps1 -Gradle gradle -TestsOnly
python tools/check_publication.py
~~~

Run release Lint for the Android modules you touch. If you change the
Telegram engine, run `go mod verify`, `go test ./...`, and `go build ./...`
from `telegram/engine`. For viewer, storage, or authorization changes, also
try the flow on an emulator or test phone. Say which checks you ran and
whether you used fixtures or a real service.

Keep changes small enough to review. If you add a dependency or asset, link to
its source and license and keep the upstream notices. Tato changes in this
repository belong on the Gallery side of the [local
interface](connectors/tato/README.md). The public repository carries the
interface documentation and Gallery client.

The app follows the device language in English and Spanish. Keep both resource
files in sync when you change a label. Use English for public documentation and
pull request descriptions.
