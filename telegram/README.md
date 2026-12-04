# Connect Telegram

Download **Gallery Lite** or **Gallery Full** from the [latest Gallery release][release].
Follow that release's notes to download the compatible **Sources Connector**.
The connector may be linked from an earlier release rather than listed under **Assets**.
Install both in the same Android user on an ARM64 device running Android 12L
or later.

1. Unlock Gallery and go to **Sources → Telegram → Set up connection → Open connector**.
2. Enter your own **API ID** and **API hash** from [my.telegram.org](https://my.telegram.org).
3. Enter your phone number, the code from Telegram, and your two-step password if asked. This creates a separate Telegram session. Enter the credentials on the phone.
4. Tap **Choose chats**. Select the channels, groups, private chats, or **Saved Messages** you'd like to see, then tap **Save selection**. The picker includes archived chats.
5. In the same source settings, choose **Authorize connection** and review the selection. Return to the library and tap **Update**.

Gallery can read the history, thumbnails, and media you selected. Choosing a
different set of chats requires approval again. Opened media can report
reads or views to Telegram. Secret, ephemeral, and protected content is
excluded. Visual search is unavailable for Telegram.

Revoking Gallery access stops sharing your chats while keeping the Telegram
session. Telegram's own session controls and rate limits still apply.
You can always use Gallery's [local file library](../README.md#what-works-without-an-account)
without signing in.

## Standalone build

The [build guide](../docs/build.md) covers the older standalone companion and
the current [isolated source setup](../docs/build.md#isolated-sources). The
standalone app holds its own encrypted Telegram session, chat selection, and
Gallery grant. It also supports separately authorized [web sources](../webconnector/README.md).
To move from standalone to the isolated setup, sign in and choose your
chats again.

The standalone build in this tree is `local.ttlab.telegram` 2.0
(version code 4), with a minimum of Android 12 (API 31). Its Telegram
provider is `local.ttlab.telegram.bridge` and the signature permission is
`local.ttlab.permission.TELEGRAM`. Its Web provider is
`local.ttlab.telegram.web.bridge` and uses the separate signature
permission `local.ttlab.permission.TELEGRAM_WEB`. They check the calling
app and the authorization for the source.

Go dependencies are pinned in [go.mod](engine/go.mod) and
[go.sum](engine/go.sum). Their terms are in the
[Go notices](engine/THIRD_PARTY_NOTICES.txt).

[release]: https://github.com/Jhoan-JS/media-gallery-android/releases/latest
