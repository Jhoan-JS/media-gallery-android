# Connect a website

Gelbooru and Rule34.xxx start off. With the
[current Gallery and Sources Connector](../README.md#get-started) installed
in the same Android user, go to **Fuentes** and open **Configurar conexión**
for the site you want. Enter its account ID and API key, then tap
**Habilitar y autorizar**. In Gelbooru, look under **API Access Credentials**
in your account settings.

## Browse and search

Gelbooru opens on recent posts. Set **Etiquetas de inicio** in the web
library settings if you'd like it to open on posts matching your tags.
Type in search to look up other tags. Images and videos share the same
grid. The next page loads as you scroll and the grid keeps your place
when you close the viewer.

Use **Filtros** to narrow the feed by file type, orientation, or watched
status. **Tamaño de miniaturas** changes the grid density, and
**Encuadre de miniaturas** can show the full preview. Tap the star to name
and save a search. From a post, **Etiquetas del sitio** lets you add or
exclude a tag from your current query, or search for that tag by itself.
Swipe forward at the end of the loaded grid to continue to the next page.
Search is limited to 40 pages of 30 posts and may stop sooner if the site
has no more results.

## Accounts and storage

Gelbooru shows the ratings its API returns for your account.
Rule34.xxx is limited to posts rated **Safe**. The site receives search
terms and its CDN receives requests for images and videos. Each site has
separate settings and credentials.

Gelbooru uses in-memory results and media buffers, including for
`Cache-Control: no-store` responses. Gallery drops the temporary results,
media, and viewer marks when that session ends. Saved searches, startup
tags, and credentials stay encrypted. Rule34.xxx uses encrypted persistent
catalog and media storage. Web sources support playback inside Gallery.
Permanent downloads and export are unavailable for these sources.
Use **Revocar y apagar** to remove a site's key and stop its requests.

An older Web Connector can coexist with the current setup. Moving a site
requires entering its credentials again with the same account ID. For keys
you previously saved in the standalone connector, use its revoke action
to remove them from that installation.

## Media requests

Gelbooru's catalog can return XML or JSON. The connector looks up
individual post IDs through its JSON API. It follows media links from
the catalog to allowed hosts and uses the API origin as the referrer.
API credentials and search terms stay with requests to the API.

Gallery plays compatible videos with Media3. Gelbooru can seek by byte
range when the CDN provides a strong ETag or a usable last-modified
timestamp. If it can't safely use ranges, the connector can buffer a
single response of up to 24 MiB in memory. Larger files in that case
show an error. Rule34.xxx video needs a strong ETag and byte ranges.

[Gelbooru API](https://gelbooru.com/index.php?id=18780&page=wiki&s=view) ·
[Gelbooru terms](https://gelbooru.com/tos.php) ·
[Rule34 API](https://api.rule34.xxx/) ·
[Rule34 terms](https://rule34.xxx/index.php?page=tos)

## Test with local media

Run `:app:testDebugUnitTest`, `:telegram:testDebugUnitTest`, and
`:webconnector:testDebugUnitTest`. Build the common debug connector with
`-PwebFixture` to test without contacting either site. Use a synthetic
`fixture.png` and a seekable `fixture.mp4` in `.qa/web-fixture` or pass
their folder with `-PwebFixtureAssets`.

In an isolated emulator, use `fixture_gallery` for Rule34.xxx or
`fixture_gelbooru` with `gel_fixture_key` for Gelbooru. These are test
values. Release builds leave out the fixture assets and transport.
Use approved non-explicit samples to check live API responses and CDN
range behavior separately.
