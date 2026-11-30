# Tato connection

The [Sources Connector 3.2 release][release] includes the Tato runtime.
Sign in there, then open **Fuentes → Tato → Configurar conexión → Autorizar
conexión** in Gallery. Review the active account before granting access.
Use both apps in the same Android user. Each user keeps their own account
and authorization.

This repository includes [the Gallery client](../../app/src/main/java/local/ttlab/gallery/Source.java)
and the interface it uses. The Tato runtime in the release keeps its own
terms and notices.

## Provider contract

Gallery reads from `content://local.ttlab.bridge`. The provider requires the
signature permission `local.ttlab.permission.GALLERY`. It also checks the
calling package, Android user, and active account grant. The authorization
screen is `local.ttlab.tato.GalleryAuthorizeActivity`, opened with
`startActivityForResult`. The connector keeps the grant in its own
Keystore-protected app storage. Switching accounts or signing out stops
reads under the previous grant.

| Path | Returns |
| --- | --- |
| `identity` | Cursor with the opaque `account` ID |
| `capabilities` | `protocol`, `max_range`, and `rpc_block` |
| `channels` | ID and title, with optional `peer_key` |
| `media/{channel}?cursor={cursor}&limit=50` | Media cursor with `next` and `newest` extras |
| `thumb/{channel}/{message}` | Thumbnail when one is available |
| `file/{channel}/{message}` | File range |
| `stream/{channel}/{message}` | Bounded sequence of ranges |

Every request except `identity` carries the authorized `account`. Media
reads also carry a `revision` so ranges from different versions of a file
aren't combined. Media pages include `id`, `channel`, `name`, `mime`, `size`,
`date`, `width`, `height`, `duration`, `revision`, and `content_key`.
A positive next cursor must move toward older history.

Gallery opens media with a read-only `ParcelFileDescriptor`. The file and
stream paths take `offset` and `length`. Protocol 2 uses offsets aligned to
131,072 bytes and ranges up to 1,048,576 bytes. Gallery checks boundaries,
lengths, cancellation, and source identity and treats returned metadata and
bytes as untrusted input. The provider shares catalog and media data only.

[release]: https://github.com/Jhoan-JS/media-gallery-android/releases/tag/gallery-v2.31-sources-v3.2
