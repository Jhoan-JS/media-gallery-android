# Embedded video player

This ARM64 payload runs in the Sources Connector's video process. Its Java dependencies are loaded separately from the connector's messaging code. Gallery runs without the Android Internet permission.

Build with Gradle 9.5, JDK 21 and Android SDK 37.2. Pass the path to a compile-only JAR of the shared `OfficialVideoSurface` interface as `-PplayerInterfaceJar`, and a directory containing the original signed `ublock-origin.xpi` as `-PsignedBlockerAssets`. The output goes into the connector as part of release packaging.

[GeckoView](https://firefox-source-docs.mozilla.org/mobile/android/geckoview/consumer/geckoview-quick-start.html) is distributed under the [Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/). The [uBlock Origin extension](https://addons.mozilla.org/en-US/firefox/addon/ublock-origin/) is distributed under [GPL-3.0](https://github.com/gorhill/uBlock/blob/master/LICENSE.txt). Keep the original extension signature and the third-party notices with any distribution.
