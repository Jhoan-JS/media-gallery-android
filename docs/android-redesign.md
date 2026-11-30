# Notes on the Android redesign

The library kept growing while options spread across the app. The redesign
put the work back into four places. **Library** is for browsing, **Saved**
is for items you plan to return to, **Downloads** is for the queue and
offline copies, and **Sources** is for connecting accounts and websites.

## How the screens fit together

- Open into the last library after unlocking. Restore the chat, filters, search, and grid position where the source allows it.
- Keep the source switcher in the library header. Each source remembers its own view. Gelbooru opens a fresh feed when its in-memory session ends and keeps startup tags and saved searches in encrypted preferences.
- Keep the viewer full-screen. Swipe through media and return to the same place in the grid. Put secondary viewer actions in one menu.
- Keep the download queue and errors visible next to saved copies. Show which source you're using when a feature depends on it.
- Put connection setup, authorization, and recovery under Sources. Put the vault, backups, and grid appearance under Settings.

## What to check when changing these screens

Try switching sources, opening a viewer, and going back without losing your
place. Check an empty search, a paused download, a missing connector, and an
account that needs authorization again. Use a synthetic video to check
playback and seeking. Try a narrow phone layout, font scaling, Android Back,
and screen-reader labels.

See [the design notes](../DESIGN.md) for spacing and color and [the build
guide](build.md#isolated-sources) for the companion setup.
