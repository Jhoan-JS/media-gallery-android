# Desktop mode with scrcpy

Use a recent scrcpy build with virtual display support and an Android 13 or
newer phone. Gallery runs on the phone and uses the USB connection to display
one library on your computer.

1. Connect the phone to your computer and start a separate Android display.

   ```sh
   scrcpy --new-display=1920x1080/160 --no-vd-system-decorations
   ```

2. On the phone, unlock Gallery and open the library you want to share.
   Choose **Settings → Desktop mode**. Type the code shown on the monitor, then
   choose **Share library**.
3. Browse chats and open photos or videos with the mouse. **Ctrl+F** focuses
   library search. In the viewer, use **Space** to play or pause and **Esc** to
   return to the grid.

Desktop mode works with local files, Tato, and Telegram. It follows the source's
existing access rules. Keep the default scrcpy display name. To try a 4K layout
on a phone that can encode that resolution, use `3840x2160/240` in the same
command. Use `1920x1080/160` if the phone cannot sustain 4K.

The phone's regular Gallery windows remain protected. Do not enable the session
unless you trust the computer and anyone who can see it. The computer can
record the library and media shown on its display. Choose **Stop sharing** in
the desktop library or in the phone's Gallery settings to end the session.
Gallery also ends it when the display closes, the screen locks, or 30 minutes
elapse. Desktop mode is unavailable while the strict vault is enabled.
