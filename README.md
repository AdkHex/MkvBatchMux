# MKVBatchMux

**Batch-mux a whole folder of MKVs at once.** Point it at your videos, your
audio tracks, subtitles, chapters and attachments, set the flags and delays
once, and let it run through the queue with MKVToolNix.

[![Latest release](https://img.shields.io/github/v/release/AdkHex/MkvBatchMux?label=download&color=2ea44f)](https://github.com/AdkHex/MkvBatchMux/releases/latest)
[![License](https://img.shields.io/badge/license-proprietary-lightgrey.svg)](LICENSE)

- **Windows x64** — installer on the [Releases](https://github.com/AdkHex/MkvBatchMux/releases/latest) page
- **macOS / Linux** — build from source (untested, not shipped)

---

## Screenshots

<details>
<summary><b>Show screenshots</b></summary>
<br>

**Videos**

![Videos](docs/screenshots/Videos.png)

**Subtitles**

![Subtitles](docs/screenshots/Subtitles.png)

**Audio Tracks**

![Audio Tracks](docs/screenshots/Audio.png)

**Chapters**

![Chapters](docs/screenshots/Chapter.png)

**Attachments**

![Attachments](docs/screenshots/Attachment.png)

**Mux Settings**

![Mux Settings](docs/screenshots/MuxSettings.png)

</details>

---

## Features

| | |
|---|---|
| **Batch muxing** | Scan a folder, auto-load metadata, queue every file, mux with MKVToolNix |
| **One page per track type** | Videos, Subtitles, Audio, Chapters, Attachments and Mux pages, each with its own workflow |
| **External tracks** | Inject audio and subtitles from separate files, with per-track overrides |
| **Multi-track sources** | Pick and include several tracks from a single external file |
| **Full track control** | Language, name, default flag, delay, and drag-to-reorder |
| **Import from another video** | Per-stream language, name and delay when pulling tracks out of another MKV |
| **Measured delays** | Measure each external audio track's offset against its video and fill the delay in for you |
| **Conform a different cut** | A dub with scenes missing or added is cut to the video's edit, re-rendered or frame-cut without re-encoding, and checked |
| **Subtitle sync** | Measure each subtitle's offset and frame-rate drift against the video's own subtitle track or its dialogue, Blu-ray picture (PGS) subtitles included |
| **Episode pairing** | Files pair with their video by season and episode, not by row; gaps, extras and mismatches are shown before muxing |
| **Verified output** | Turn it on and every new file is checked against what was asked, and each added dub re-measured inside it, before it replaces anything |
| **Recipes, sessions, watch folders** | Save a show's rules and reuse them, save and reopen a whole workspace, and mux new episodes as they arrive |
| **Safe queue** | Validation, change reports, progress tracking, pause and resume |
| **Advanced mux settings** | Chapters, attachments, tags, safety checks |
| **Desktop workspace** | Menu bar, docked list and inspector, an Output log and a History of past runs, dark and light themes |

---

## Install (Windows)

1. Download `MKVBatchMux_<version>_x64-setup.exe` from the
   [latest release](https://github.com/AdkHex/MkvBatchMux/releases/latest).
2. Run it. The installer is not yet code-signed, so SmartScreen shows
   *"Windows protected your PC"* the first time — click **More info → Run anyway**.
3. Open the app. If **MKVToolNix** or **MediaInfo** are missing it offers to
   download them from their official sites (Settings → Dependencies).

**FFmpeg and the delay-measurement engine are bundled** — nothing else to install.

> Every release lists the installer's SHA-256 in its notes, and the app only
> accepts updates signed with the key in `src-tauri/tauri.conf.json`.

### Automatic updates

Installed builds check GitHub Releases shortly after launch and every six
hours, and offer a newer version as a toast with an **Install** action.
Settings also has **Check now**.

Nothing installs without being asked. Checks are skipped while a mux batch is
running, and each version is offered once per session — installing restarts
the app, and a batch can be minutes from finishing.

---

## Measuring delays

**Measure delays** (Audio tab) measures each external audio track's offset
against the video it will be muxed into and fills in the delay field. It uses
the same analysis engine as
[AudioSyncMaster](https://github.com/AdkHex/AudioSyncMaster), and is built to
report the **same number** for the same files:

- The engine is pinned to an AudioSyncMaster **release** (`v2.26.0`), never to
  its `main` branch. Settings → *Audio analysis engine* shows the stamp.
- The measurement parameters (sample windows, window length, maximum offset)
  default to AudioSyncMaster's (6 × 45 s, 60 s) and are editable in Settings →
  *Delay measurement*, within the same limits. If you changed them in
  AudioSyncMaster, set the same values here — a different window count samples
  different points in the film and gives a different number. The request is
  the one AudioSyncMaster sends: no fast pass, whatever the search range.
- What follows the windows is the engine's, not either app's: a pair that is
  not one clean delay is laid along its whole timeline, and a dub nothing was
  found of within the search range is looked for over five minutes. Both apps
  ask for both by default, so neither can differ by which steps it ran.
- The **cut check** is on in both by default. It decides whether a jump in
  the offset is called a cut and held back, or filled in with a note; the
  delay is the same either way.
- The reference track defaults to the video's **first audio stream**, as in
  AudioSyncMaster. Choose another in the *Reference audio track* panel.
- FFmpeg decodes the audio. Older builds (6.1, Ubuntu 24.04's) decode the
  encoder priming a container marks to be skipped as sound -- 1024 samples of
  AAC, 256 of E-AC3 / AC-3 -- which put every delay on such a track 5-64 ms
  late; the engine reads that from the track starting before zero and decodes
  past it, so every build measures the same. AudioSyncMaster uses the FFmpeg
  installed on your machine, so this app does too: it searches your PATH, the registry PATH and the winget/Chocolatey/Scoop
  locations, and only falls back to the bundled copy when none is found.
  Settings → Dependencies shows which `ffmpeg.exe` is in use.

<details>
<summary>The one deliberate difference from AudioSyncMaster</summary>
<br>

The row shows the delay **at the start of the file** (`delayAtStartMs`),
which is the value `--sync` applies and the value AudioSyncMaster's own *Fix*
applies. AudioSyncMaster's headline is the mid-file value; the two only differ
on a file flagged *Drift*, where its detail panel shows the same start value
as *Applied from t=0*.

</details>

A result is measured and shown but **not filled in** when the engine flags a
different cut, the offset is over five minutes, or the confidence is below 50 %.
Each of those has an **Apply anyway** action once you've checked the files.

### Speed

Measuring reads six 45 s windows from each file. Every window of the video is
decoded at once, and the dub's as soon as the first window has found where it
sits, so a pair at one delay -- nearly all of them -- takes about a second,
whatever the length of the film; the audio read and the number measured are
the same as when the windows were read one after another.

A dub that starts after the video does (it lacks the recap, +92 s being
common) leaves the first windows with nothing to find. When the windows that
found it agree, or one long window says where it sits, the pair is measured
again with every window inside the dub: seconds, not a read of both files.

A dub at **another frame rate** from start to end (24 against 23.976 being
the common one) is answered by the same windows, in a couple of seconds for a
two-hour film: their offsets lie on the line of one conversion, and a cut
anywhere would have moved every window after it off that line. Where the
dub's speed was changed with its pitch kept, it holds no offset for longer
than a few hundredths of a second; the delay is then good to a few
milliseconds, not to the sample, and the row says so.

Only a pair that is **neither one clean delay nor one clean conversion** -- a
window that found nothing where the dub has audio, a step, a weak match -- is
laid along its whole timeline, so its cuts come back listed. That reads both
files end to end, ten minutes of each at a time side by side: around fifteen
to twenty-five seconds for a two-hour film on a ten-core machine, and over a
minute where a track is TrueHD, which cannot be read from the middle exactly.
*List the cuts* in Settings → *Delay measurement* turns it off, and such a
pair is then reported from the windows alone.

### Minor cuts: shown, then fixed

Two masters of one film often differ by a second or two of black between
scenes or at an act break. No one delay fits such a dub after the first of
them, and nothing but silence is missing or extra. A pair whose every cut is
2 s or less -- with no scene replaced, no frame-rate difference and nothing
the dub could not be matched for -- is measured as **N minor cuts**:

1. **Shown**: when measuring ends, a notice says how many dubs have cuts and
   which are minor, and each row lists them with their times and sizes.
2. **Fixed**: the dub is then cut and padded on its own frames (the lossless
   conform below: nothing is re-encoded, each edit lands within half an audio
   frame) and checked against the video again. The fixed copy is muxed at
   delay 0; **Undo** goes back to the original. A dub whose codec cannot be
   cut that way (FLAC, PCM, TrueHD, DTS) is re-rendered instead, and the row
   says so.

*Fix minor cuts* in Settings → *Delay measurement* turns the second step off:
the cuts are still shown, with a **Fix minor cuts** button on the row and
beside Apply. A slip of about a frame or less needs nothing done and keeps
its delay. Anything larger is a **Different cut**: it is reported, never
changed on its own, and can be conformed here or opened in AudioSyncMaster's
Dub sync, which is where a dub is re-laid scene by scene.

### Timeline scan: cuts and frame-rate changes in every pair (off by default)

A pair the windows call one clean delay is not read end to end. Turned on in
Settings → *Delay measurement*, **every** pair's whole runtime is
scanned with
AudioSyncMaster's *Dub sync* planner, run in plan-only mode with its own
defaults, so nothing is written. The measurement samples six windows and can
miss a cut between them, or a trim of a frame or two. The scan follows the dub
through the entire video at 2 ms resolution and adds these to the row:

- **N edits · 1 major · 2 to check**: every place the dub stops following the
  video, however small (a one-frame trim to a ten-minute scene), with its time
  (`h:mm:ss.mmm`), where it is in the dub, its size in ms and frames, and how
  the sync moves from there. Each is graded minor (under 1 s), moderate (under
  30 s) or major, and marked *(check)* when it rests on less than 30 s of dub,
  which is also what a repeated music cue matched in the wrong place looks like.
- **FPS 25.000 → 23.976**: the dub was mastered at another frame rate and only
  lines up played faster or slower. A plain delay drifts. The warning says
  which rate to convert from and to, gives the FFmpeg filter that converts it
  sample-exactly, and the delay to use once it is converted.
  **Correct frame rate** instead writes a timestamp stretch; mkvmerge stretches
  first and shifts after, so the delay is scaled by the same ratio when muxed.
- **Lip-sync check**: the scan's opening offset differs from the measured
  delay by more than 45 ms, where lips visibly lead or trail the voice.
  **Use timeline delay** writes the scan's value instead.
- **Unconfirmed**, **Ends early**, or **No cuts** when the dub follows the video
  in one piece. **Timeline details** shows the engine's full plan table, the
  same one AudioSyncMaster shows.

A pair the six windows cannot settle on their own is already measured along
its whole timeline by the engine itself, as AudioSyncMaster does, and that
plan is the row's scan, so it is not scanned twice.

It is off by default because it reads both files of every pair end to end:
minutes per film on a large BluRay encode, where the windows take a second.
It only warns: the delay written is still the measured one.

### Conforming a dub of a different cut

A delay cannot fix a dub that lacks a scene the video has, or has one it
lacks. A row measured **Different cut** offers **Conform** (on the row, in
bulk beside Apply, or from the file's dialog): the engine's Dub sync plan, the
same one the timeline scan shows, places every stretch of the dub where it
belongs on the video's timeline, and the conformed copy is muxed instead of
the original, at delay 0. **Undo** goes back to the original. Two ways,
chosen in Settings → *Delay measurement*:

- **Re-rendered** (the default): AudioSyncMaster renders the track in the
  dub's own codec and bitrate (or FLAC) and checks it against the video;
  scenes the dub lacks are filled from the video's own audio, as
  AudioSyncMaster does.
- **Lossless**: the dub's own frames are cut and joined by mkvmerge, with
  silence encoded in its codec where a scene is missing; nothing is
  re-encoded and each edit lands within half an audio frame (16 ms for
  E-AC-3). The result is planned against the video again and must be within
  one frame everywhere. A dub that cannot be cut this way (another speed,
  FLAC, PCM, TrueHD, DTS) is re-rendered instead, and the row says why.

Conformed copies go to a `MKVBatchMux conformed` folder beside the dub;
nothing overwrites the original. A file that also brings its own subtitles
into the mux is not conformed, as the conformed copy carries the dub alone.

### Syncing subtitles

**Sync subtitles** (Subtitles page) measures each external subtitle with
AudioSyncMaster's Subsync engine: against a text subtitle track inside the
video when there is one (in its language if possible), which lines up cue
for cue; else against a full Blu-ray picture (PGS) track inside it;
otherwise against the dialogue in the video's audio. A plain offset
fills in the delay, applied with **Apply** like an audio delay; a frame-rate
drift or a cut gives a re-timed copy (`MKVBatchMux synced` beside the
subtitle), muxed instead of the original at delay 0. A weak result is shown
but not filled in.

Blu-ray picture subtitles (PGS: a `.sup`, or a PGS track in an `.mks`/`.mkv`)
are synced by when their pictures are on screen, without reading them: the
timing is all the engine compares. Their re-timed copy is a `.sup` with the
same pictures at the new times. DVD picture subtitles (VobSub) are not synced.

### Pairing files with their videos

Audio, subtitle and chapter files pair with videos by season and episode when
their names say (`S01E02`, `1x02`, `S01E01-E02`, `Season 1/…`, ` - 02`,
`第2話`…), and by row order otherwise; **Pair by** switches a page between the
two. A missing episode leaves an empty row rather than shifting the rest, a
second file for one episode or a file beside another episode's video stops
the mux with the row named, and lengths more than 5 % apart are flagged.
**Match by audio** places files whose names say nothing by listening to them
against the unpaired videos. Dragging a file to another row pairs it by hand.

### Verification after muxing

Off unless you turn it on (Mux → Options → *Check each new file*): measuring
the added audio again reads minutes of a large film. On, each new file is read
back before it counts as done and before it replaces a source:

- **Structure**: the tracks of each type, the added tracks and their
  languages, the order, names and flags asked for, chapters, and a length that
  matches the source's.
- **Sync**: each added audio track is measured against the original audio
  inside the new file and must be within 40 ms (adjustable). A failing quick
  check is confirmed along the whole timeline before the job fails.

A file that fails is kept as `<name>.unverified.mkv` and the source is left
as it was. The queue shows *Verified*, *Verified with warnings* or the failed
check, and the job's details list every check.

### Recipes, sessions and watch folders

- **Sessions**: File → *Save session…* / *Open session…* keep the whole
  workspace in a `.mbmux` file, the workspace is saved as you go and offered
  back at the next launch, and the mux options survive a restart. Files that
  have moved since are listed when a session opens.
- **Recipes** (File → *Recipes…*): a show's track rules (drop commentary,
  make the dub default, rename, set languages), its audio and subtitle slots,
  an output name with `{show}`, `{season}`, `{episode}` and
  `{original_filename}`, its destination and mux options, and what to do with
  measurements (apply above a confidence, conform different cuts).
  *Apply recipe…* lists every change before it is made.
- **Watch folders** (File → *Watch folders…*, off by default): a folder is
  checked every few seconds, also on a network share; once a new episode has
  stopped growing, and nothing else is running, it is loaded, paired with the
  files in its dub, subtitle and chapter folders, measured, conformed if its
  recipe says so, muxed, and the result goes to History. An
  episode that needs a look is held back with the reason.

---

## Building from source

### Requirements

| Tool | Needed for |
|---|---|
| Node.js 20+ | Frontend and build scripts |
| Rust (stable) | Tauri backend |
| MKVToolNix | `mkvmerge` / `mkvpropedit` |
| MediaInfo CLI | `mediainfo` |

### Commands

```bash
npm ci                                  # install dependencies
npm run tauri:dev                       # run the app in development
npm run typecheck                       # type-check the app, build scripts and mockup
npm run lint                            # lint
npm test                                # run the tests
npm run tauri:build                     # build the desktop app
npm run tauri:build -- --bundles nsis   # build the Windows installer
```

`npm run dev` serves the UI alone in a browser. Add `?demo=<scenario>` to the
URL to fill it with a scripted example season instead of the Tauri backend:
`empty`, `ready`, `measured`, `applied`, `muxing`, `done`, `unlinked` or
`engine`, optionally with `&page=audio`, `&speed=0.2` (faster) or `&os=mac`.
The demo code is only imported in development and is not in a production
build.

`design/mockup/` holds the clickable mockup the UI was built from; see its
`DESIGN.md`.

The installer lands in `src-tauri/target/release/bundle/nsis/`. No extra
toolchain is needed; the bundler ships its own NSIS.

### Delay measurement in a dev checkout

Neither FFmpeg nor the engine is present by default. The app falls back to
whatever `ffmpeg`/`ffprobe` are on your PATH, and to running AudioSyncMaster's
`python/bridge.py` directly, so the feature is usable without a PyInstaller
build. To mirror a release build locally:

```bash
npm run fetch-ffmpeg                              # downloads a static build
FFMPEG_DIR=/path/to/bin npm run fetch-ffmpeg      # or copy from a local dir

npm run fetch-engine                              # uses ../AudioSyncMaster
AUDIOSYNC_REPO=/path/to/AudioSyncMaster npm run fetch-engine
AUDIOSYNC_ENGINE_DIR=/path/to/prebuilt npm run fetch-engine
```

These write into `src-tauri/resources/ffmpeg/` and `src-tauri/resources/engine/`.
Both are build artifacts and are not committed.

<details>
<summary>How the engine pin works, and how to move it</summary>
<br>

`package.json` names the AudioSyncMaster release the engine is built from:

```json
"audiosyncEngine": { "repository": "AdkHex/AudioSyncMaster", "ref": "v2.26.0" }
```

CI checks that tag out, `fetch-engine` refuses a checkout at any other commit
or with uncommitted engine changes, and the built engine is stamped with its
version (`ENGINE_VERSION`). CI also measures a fixture with the bundled
engine before building the installer, so a release can never go out with the
feature quietly broken.

Why it matters: building from AudioSyncMaster's `main` once shipped an
unreleased engine rewrite that flagged cuts and drift on files the released
engine measured cleanly, and the two apps disagreed by tens of milliseconds
with nothing on screen to say why.

- **To move to a newer engine**, bump `audiosyncEngine.ref` to the new release
  tag in a commit of its own. CI warns when AudioSyncMaster has a newer
  release than the pin.
- **To try an unreleased checkout locally**, set `AUDIOSYNC_ALLOW_UNPINNED=1`.
  The stamp then says so, and the Measure button warns that results may
  differ from AudioSyncMaster's.

</details>

### Releases and CI

**Every push to `main` is released.** The **Release** workflow first runs the
CI checks (typecheck, lint, tests, `cargo check`, `cargo test`), then builds the
Windows installer with the bundled FFmpeg and engine, signs the updater bundle,
and publishes a GitHub release marked *latest*; installed apps pick it up
automatically. Pull requests run the same checks without releasing, and a push
that only changes documentation is neither checked nor released.

The version is decided by the workflow (`scripts/decide-version.mjs`): the next
minor after the newest `v*` tag, or the repo's own version when that is newer.
It is written into the build only, never committed back, so `package.json` may
lag the latest release; the Releases page is the record of what shipped. Pushes
close together are released one after another, each under its own number. A
build that fails publishes nothing, and the next push takes the same number.

To choose the number yourself (a patch or a major), set it and push:

```bash
npm run release -- patch --push     # or major / 2.0.0
```

This writes the version into `package.json`, `tauri.conf.json`, `Cargo.toml`
and the lockfiles, commits `Release vX.Y.Z` and pushes it. Release notes are the
commit subjects since the previous release.

<details>
<summary>Repository secrets (required for auto-update)</summary>
<br>

Updates are cryptographically signed and the app rejects unsigned ones, so CI
needs two secrets. Without them the build still succeeds and publishes an
installer for manual download, but no `latest.json` is generated and
auto-update stays off (the workflow logs a warning saying so).

| Secret | Value |
|---|---|
| `TAURI_PRIVATE_KEY` | Contents of the updater private key file |
| `TAURI_KEY_PASSWORD` | The key's password (empty string if none) |

**Keep the private key safe.** If it is lost, already-installed apps can no
longer be updated — every user would have to reinstall by hand. The matching
public key lives in `src-tauri/tauri.conf.json` under `tauri.updater.pubkey`.

To generate a fresh keypair (this invalidates existing installs):

```bash
npx tauri signer generate -w ~/.tauri/mkvbatchmux.key
```

</details>

### Project structure

```text
src/
  ui/         The design system: frame (title bar, menus, page bar, dialogs), controls, styles
  app/        The shell: pages, menus, shortcuts, Output and History docks, Preferences
  features/   The workspace pages, their dialogs, hooks and logic
  shared/     Types, data and backend calls shared across features
  dev/        The browser demo (development only)
design/       The clickable mockup the UI follows
src-tauri/    Rust backend, Tauri configuration and the macOS menu
docs/         Project documentation and screenshots
scripts/      Project maintenance scripts
```

---

## License

Copyright (c) 2026 Ionicboy (AdkHex). All rights reserved — see [LICENSE](LICENSE).
The source is published for reference; the installer is free to download and use.

The installer bundles FFmpeg (LGPL) and the AudioSync analysis engine, and can
download MKVToolNix (GPL) and MediaInfo (BSD) on request. See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for each component's license
and where to get its source.
