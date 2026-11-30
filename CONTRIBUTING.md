# Contributing

If you spot a bug, include the app version, Android version, source, and the
steps that led to it. A synthetic image or video is enough when the file
matters. Keep API keys, account identifiers, session files, and private media
out of issues and pull requests.

Start with the [build guide](docs/build.md). Once the Telegram engine is
ready, run these checks from the repository root.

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

The app's labels are in Spanish. Write public documentation and pull
request explanations in English.
