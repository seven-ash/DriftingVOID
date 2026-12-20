# Changelog

Releases of Drifting VOID. Each release has its installer on the
[releases page](https://github.com/seven-ash/DriftingVOID/releases).

## 1.2.1.R — 2026-12-21

### Fixed
- `Ctrl+Shift+C` did nothing; it copies the area to the clipboard again.
- The scissors followed the picture from before the playhead, a video's
  frame or a dial had changed it.
- Giving up a drag with `Esc` now undoes every kind of drag (walls, the
  3D space's mask, reference and tape, line ends, text width, pen
  erasing), leaves no empty undo step, and keeps the document marked as
  saved if it was.
- A size change with `Ctrl`+drag can be cancelled with `Esc` or a right
  click, and is cancelled when the window loses focus (`Ctrl+Esc` opens
  the Start menu, so the `Esc` never reached the app).
- Results of slow work (imported files, selections) no longer land while a
  name or text is being typed or a list item dragged, and no longer wait
  for the next mouse move after a question closes.
- Sound playback no longer stalls the window while starting or stopping,
  and decoding a long sound uses half the memory.
- The video cache gives memory back when the system runs short, and two
  layers showing two parts of one video both play from memory.
- Very long texts lay out quickly; motion blur keeps the picture's last
  row and column.

## 1.2.0.R — 2026-12-21

### Added
- **Layer groups.** `Ctrl+G` or the folder button groups the selected
  layers, `Ctrl+Shift+G` ungroups them. An FX layer in a group filters only
  the layers below it in that group. Groups can be folded, hidden, renamed,
  duplicated and moved as a whole.
- **Brush strokes stay strokes.** They are kept as their input and drawn at
  the size shown, so they stay smooth when zoomed in, and painting far
  zoomed out is as fast as at 100 %. Masks and recorded strokes are still
  pixels.

### Changed
- **The window keeps running during slow work:** importing photos and
  videos, the selection tools, finding lines, and copying to the clipboard.
- A mask always sits just under its layer in the list and moves with it.
- A locked layer cannot be deleted, renamed, keyed or moved into or out of
  a 3D space. It can still be reordered.
- With several layers selected, changes to FX values, volume, mute, and
  video speed and looping reach all of them.
- `Delete` with strokes or pixels selected erases only those and never
  removes the layer.
- Projects that use layer groups or brush strokes open only in this
  release or later; earlier ones ask for an update (1.1.0.R) or cannot
  read them.

### Fixed
- Dropping or pasting a link to a local file could delete that file.
- Files from elsewhere are handled more carefully: damaged projects are
  read within limits, video files can no longer make FFmpeg open web
  addresses, FFmpeg is not started from the current folder, and updates are
  accepted only from this repository.
- Memory use grew while zooming with FX layers.
- Strokes drawn very far from the centre could hang the app.
- Photos larger than the graphics card allows, and very large or tiny
  exports, could fail or switch the GPU off.
- Stepping through a video's frames made empty undo steps.
- Losing the window's focus during a drag left the drag stuck.
- Rotating in 3D could jump by a full turn; layers on skewed walls could
  shift.
- The start-up update check could wait until the mouse moved.

## 1.1.0.R — 2026-11-12

### Licence
- From this release Drifting VOID is under the **GNU Affero General Public
  License, version 3 or later**, with the same attribution terms
  (`NOTICE`). Releases up to 1.0.1.R were published under the GNU GPL,
  version 3 or later, and stay available under it.
- The notices now name the code this program's source follows: the LSD line
  segment detector (AGPL), the Oklab and Okhsv colour conversions and one
  shader function (MIT), and two formulas from GIMP (GPL).

### Added
- **Recovery copies.** Unsaved changes are copied every 30 seconds. After a
  crash or a power cut, the next start offers to recover them.
- **FX layers remember each filter.** Changing a layer's filter keeps the
  old filter's settings, curves and keys, and brings them back when the
  layer returns to it.
- **A looping video's sound loops** with its picture, on the timeline and
  in exported video.
- **Text has its own colour.** The text tool keeps the last colour a text
  was given; changing the main colour no longer recolours a selected text.
  The tool's options show the colour.
- **Pretendard JP is the default font** for new text (Korean, Japanese and
  Latin; it ships with the app). Text in existing projects keeps its font.
- **Locked layers** show their properties locked: dials in the accent
  colour, fields with an accent edge, and no input taken.
- After an update the project that was open is opened again.

### Changed
- **Undo** no longer moves the playhead or switches the timeline. It also
  leaves a video's preview position, loop switch and speed and a space's
  grid switch alone.
- A copy run from an unzipped folder does not check for updates; only an
  installed copy can update itself.
- A text's outline, border and box colours come back as they were when
  switched off and on.
- The palette's hue bar starts at pure red.
- Project files state their format version; a project made by a newer
  version says so instead of failing with an unclear error.
- Projects are written through a temporary file, so a failed save cannot
  damage the existing file.

### Fixed
- A second close request closed the app without asking about unsaved
  changes.
- Dials changed a value that was outside their range just by showing it; a
  text turned past 180° could jump.
- With no GPU path available, exports left FX layers out without saying
  so. They now refuse and say why.
- The playback cache missed edits to FX curves, the grain switch, the
  alpha source and pen strokes changed inside the same bounds.
- A 3D space that follows a photo did not follow it in exported video.
- Stacked FX layers became slow very quickly (nine layers: about 77 ms a
  frame, now about 3 ms).
- A missing video file started FFmpeg hundreds of times; a sound device
  that went away stopped timeline playback; an update that could not start
  still closed the app.
- Crashes: pasting an address with Korean text in it, trimming a sound
  clip of zero length.
- Keys dragged together could change order or merge; the eraser missed on
  a drawing placed in a 3D space; a deleted space left its layers marked
  as placed; one wheel notch moved a dial many steps.
- New and Open left parts of the previous document behind (selection,
  cameras, playback).
- A sound still decoding was left out of an exported video; an export
  whose video file was missing ended as if it had worked.

## 1.0.1.R — 2026-11-02

The first public release.

### Added
- **Updates inside the app.** A newer release shows as a quiet notice right
  of the menus. A click downloads its installer and checks it, then
  updates and reopens the app. It can be switched off in
  *Settings → Check for updates*.
- **Curve editor** for the Curves filter: points on a graph per channel
  (RGB, R, G, B). Right-click a point to set its left, right or both
  tangents to Constant, Linear, Free or Auto. Free tangents have handles.
- **Channel to alpha**, a new FX filter: R, G, B or luminance, through its
  own curve, becomes the alpha.
- **Grain** can change every frame.
- **Vignette and colour fringes** follow the camera being filmed and turn
  with it.
- **Installer** for English, Korean and Japanese. It installs per user,
  without administrator rights, and can download FFmpeg with a checksum.
- **The manual online** at
  [seven-ash.github.io/DriftingVOID](https://seven-ash.github.io/DriftingVOID/).

### Changed
- Drifting VOID is free software under the GPL-3.0-or-later, with
  attribution terms (`NOTICE`). Third-party notices are included.
- Curves from earlier projects become points on the graph.

## 1.0.0.R — 2026-11-01

The first release, shared privately as a beta.
- Infinite canvas for photos at their full resolution.
- Raster brush and vector pen with pressure and smoothing; text, shapes
  and an OKHSV palette.
- Masks: painting, region picking, GrabCut and intelligent scissors.
- FX layers with 18 filters, all values keyable.
- 3D spaces matched to photos from vanishing lines, with a 3D workspace.
- Timeline with keyframes, canvas cameras, video and sound, and recorded
  strokes.
- Picture and video export on the GPU through FFmpeg.
- Interface and manual in Korean, English and Japanese.
