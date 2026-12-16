# Desktop mode with scrcpy

Use a recent scrcpy build with virtual display support and an Android 13 or
newer phone. Gallery runs on the phone. One pairing lets you browse your
configured libraries on the computer for up to 30 minutes.

1. Connect the phone to your computer and start a separate Android display.

   ```sh
   scrcpy --new-display=1920x1080/160 --no-vd-system-decorations
   ```

2. On the phone, unlock Gallery.
   Choose **Settings → Desktop mode**. Type the code shown on the monitor, then
   choose **Share libraries**.
3. Use the source selector or **Sources** to switch between libraries without
   pairing again. Browse chats and open photos or videos with the mouse. **Ctrl+F** focuses
   library search. In the viewer, use **Space** to play or pause and **Esc** to
   return to the grid.

Desktop uses the same library, filters, search, downloads and viewer as
the phone. The two screens remember their last library, grid position, sort
order, filters and playback positions separately on this device. Favorites,
saved files and organization are shared. Gelbooru search results and
playback positions last only for the browsing session.

Desktop mode works with local files, Tato, Telegram and web libraries.
Each source still requires its own authorization. Manage connections,
security and backups on the phone. Erome and Pornhub video playback on the
computer requires Sources Connector 3.13 with Gallery 2.45 or newer.
Version 3.12 lacks this feature. Use an updated connector for simultaneous Gelbooru
sessions when using the standalone web provider.

Keep the default scrcpy display name. To try a 4K layout
on a phone that can encode that resolution, use `3840x2160/240` in the same
command. Use `1920x1080/160` if the phone cannot sustain 4K.

The phone's regular Gallery windows remain protected. Do not enable the session
unless you trust the computer and anyone who can see it. The computer can
record anything visible on its display, including library dialogs. Choose **Stop sharing** in
the desktop library or in the phone's Gallery settings to end the session.
Gallery also ends it when the display closes, the screen locks, or 30 minutes
elapse. Desktop mode is unavailable while the strict vault is enabled.
