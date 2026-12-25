# Movement on the phone

Decided by the owner on 23 December (rows 1394, 1433 and 1827).

- Smooth comes before heat and battery. Every movement runs at the screen's own rate (60 pictures a second) with no dropped picture: page zoom, scrolling, sheets, Apps, the window list, the keyboard, loading bars, spinners, video.
- The first picture of a movement follows the touch at once. Its length is the token `desk-slide-duration`; a surface that comes in also goes out. A movement never keeps the next touch waiting.
- No movement is stepped, cut short or left out to save heat, battery or CPU. They are limits only: the phone pauses at 75 °C and stops at 85 °C. Heat never changes the battery mode.
- Endless indicators move with `transform` and `opacity` only, so the compositor draws them alone and they never wait for the page. Nothing moves when nothing waits, and a hidden or idle screen draws nothing.

## The two battery modes

The normal mode is the default. The battery saving mode is coarser and shorter where that saves something.

`<html data-battery-mode="saving">` is the only switch on the page; without it the page is in the normal mode. It is the mode of the device the page is shown on, not of the machine it looks at. `packages/ui-shell/src/terminal-os/battery-mode.ts` writes and reads it and holds every rule of the saving mode; the rest of the page uses `--move-duration`. The test "no movement is stepped or cut short outside the battery saving mode" fails for a stepped or shortened movement anywhere else.
