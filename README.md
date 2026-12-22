# ReelScript MCP

ReelScript turns a few lines of text into a narrated, broadcast-loudness browser video. It makes product demos, training videos and test evidence for Claude and any other MCP client, from **one tool call**.

```text
@mode training
goto https://app.example.com
title Getting started | A two-minute tour
say Welcome. In this video you'll create your first project.
chapter Create a project
say& Click New project in the top right.
click button "New project"
type "Project name" "Launch plan"
click "Create"
expect text "Project created"
say That's it. You're ready to go.
```

This produces `getting-started.mp4` (1920×1080, H.264 + AAC 320k / 48 kHz at −16 LUFS), plus `.srt` and `.vtt` captions and chapter markers. The agent gets back three lines of text, not screenshots.

- **MIT licensed**, written in Rust. It ships as one self-contained binary with no Node or Python runtime.
- It drives Chrome or Edge directly over the DevTools protocol, using [`chromiumoxide`](https://crates.io/crates/chromiumoxide) (MIT/Apache-2.0) and the official Rust MCP SDK [`rmcp`](https://crates.io/crates/rmcp).

## Why it uses few tokens

| Typical browser-MCP video workflow | ReelScript |
|---|---|
| One tool call per click or keystroke, each returning a snapshot or screenshot | The whole video in one `record_video` call |
| Re-sending everything to fix one line | Edit the `.reel` file, then call `record_video {file}`, which is only a few tokens |
| Paying TTS again on every retry | Narration is cached by content hash, so re-renders are free |
| Screenshots to find selectors | `inspect_page` returns one line per element, ready to paste (`button "Sign in"`) |
| Debugging failures from images | A one-line error that names nearby matches (`Nearby: button "Sign In"`) |
| Recording to find a broken step | `check_script` dry-runs the script at full speed in seconds |

The tool definitions cost about 1,300 tokens and double as the full script reference.

## Audio quality

Most recorders request MP3 from a TTS API and then re-encode it to AAC, which compresses the audio twice. ReelScript keeps the audio lossless until the single final encode:

1. **Uncompressed sources only.** OpenAI is asked for `wav`, ElevenLabs for raw `pcm_44100`, and Kokoro, Piper and system voices write PCM WAV. MP3 is never used.
2. **One high-quality resample** to 48 kHz, using SoX VHQ (`libsoxr`, precision 28) when ffmpeg has it, then held as 32-bit float.
3. **Silence trimming** of TTS padding, so narration lands tight against the action.
4. **A sample-accurate mix** in memory. Each narration clip, click and keystroke is placed at the exact sample where it happened on the recording clock, with no mixing drift and no `amix` gain games.
5. **Two-pass EBU R128 loudness normalisation** to −16 LUFS integrated and −1.5 dBTP true peak (configurable). Linear gain is used when possible, so dynamics are preserved.
6. **Background music** (optional) is automatically ducked under the voice with a sidechain compressor and faded out at the end.
7. **One final encode**: AAC-LC 320 kbps (mp4), Opus 256 kbps (webm) or FLAC lossless (mkv). `@master on` also writes a 24-bit/48 kHz WAV master for editors.

Video gets the same treatment. Frames are captured at device-pixel resolution (default 1280×720 × 1.5 = 1920×1080; `@scale 3` gives 4K), stored in a lossless intermediate, and encoded once with x264 `slow`/CRF 16, tagged BT.709.

## Install

### Let Claude install it

Paste this into Claude Code:

```text
Install ReelScript for me from https://github.com/billsecond/reelscript-mcp. Follow the steps in https://raw.githubusercontent.com/billsecond/reelscript-mcp/main/INSTALL.md from start to finish: install anything that's missing, build it, connect it to Claude, then record the short test video and show it to me. After that, ask me if I want to add my own voice.
```

Claude asks before it installs anything, depending on your permission settings. When it's done, start a new Claude session and ask for a video.

### Install it yourself

You need **Chrome or Edge**, plus **ffmpeg** (Windows: `winget install Gyan.FFmpeg`, macOS: `brew install ffmpeg`, Linux: `apt install ffmpeg`).

You also need [Rust](https://rustup.rs) to build it (on Windows, with the Visual Studio C++ build tools).

```powershell
cargo install --git https://github.com/billsecond/reelscript-mcp --locked
```

That gives you `reelscript-mcp` on your PATH. From a downloaded copy, run `cargo install --path . --locked` instead.

> Windows note: when the project folder's path is very long, the MSVC linker can fail with `LNK1104`. Build with a short target folder, e.g. `$env:CARGO_TARGET_DIR="C:\t"; cargo build --release`.

#### Claude Code

```powershell
claude mcp add --scope user reelscript -- reelscript-mcp
```

#### Claude Desktop, Cursor, VS Code and other MCP clients

```json
{
  "mcpServers": {
    "reelscript": {
      "command": "reelscript-mcp",
      "env": { "OPENAI_API_KEY": "sk-…", "REELSCRIPT_OUTPUT_DIR": "C:\\Users\\you\\Videos\\ReelScript" }
    }
  }
}
```

## Tools

| Tool | What it does |
|---|---|
| `record_video {script \| file, out?, voice?, timeline?}` | Records, narrates, mixes and encodes the video. Returns paths, duration, loudness and pass/fail. `timeline: true` also writes a JSON timeline of every step. |
| `check_script {script \| file, live?}` | Dry run with no recording or TTS. Catches bad targets and failed `expect`s in seconds. `live: true` really waits (`wait 2s`, slow loads, full timeouts), for pages that load in stages. |
| `inspect_page {url, max?, profile?}` | Lists interactive elements as ready-to-use targets. |
| `list_voices` | Shows the available narration providers and voices. |
| `set_voice {voice, model?}` | Changes the default narrator, or the speech service's model. See [Changing the voice](#changing-the-voice). |
| `save_login {url, profile}` | Opens a visible browser so **you** can sign in. The session is saved for `@profile NAME`. |

## Changing the voice

The default narrator is **Kokoro's `af_heart`**, a natural American-English woman's voice that is free and runs offline. It needs a one-time download of about 370 MB, which the guided install does for you:

```powershell
reelscript-mcp install-kokoro
```

Until Kokoro is installed, ReelScript uses your computer's built-in voice (or OpenAI or ElevenLabs if their key is set), so it works straight away. Kokoro has 28 English voices: `af_heart`, `af_bella`, `am_michael`, `bf_emma`, `bm_george` and more (`a` = American, `b` = British, `f` = woman, `m` = man). `reelscript-mcp voices` lists them all. Choose one by name, such as `reelscript-mcp voice michael`, or add your own voice at any time.

Tell the agent, e.g. *"Use C:\voices\my-voice.onnx for my videos"*, or use the command line:

```powershell
reelscript-mcp voices                          # what is available, and what is in use
reelscript-mcp voice C:\voices\my-voice.onnx   # a Piper file (its .onnx.json must sit beside it)
reelscript-mcp voice my-voice                  # a voice file used before, by name
reelscript-mcp voice openai:nova               # another provider
reelscript-mcp voice auto                      # back to automatic
reelscript-mcp render demo.reel --voice my-voice   # one recording only
```

A new voice speaks a test line before it is saved. If it can't, the old one stays. You can listen to the sample at `~/.reelscript/voice-sample.wav`. The choice is saved in `~/.reelscript/config.json`, which stores only the path: the voice file is never copied, uploaded or bundled. If `piper` isn't on PATH, add `--piper PATH` once and it is remembered.

### A voice service

Any service with an OpenAI-style speech API works, on your own computer or on the web. Put its address and key in a text file, in any layout:

```text
Key: sk-…
URL: http://localhost:8000/v1
```

```powershell
reelscript-mcp voice C:\keys\voice.txt     # connect, and use it
reelscript-mcp voice excited               # one of the service's other voices
reelscript-mcp voice --model fast-gpu      # one of its models (`voices` lists them)
```

A script can pick a model for one video with `@model NAME`. The report names the model in use, e.g. `voice service:calm (fast-gpu)`.

ReelScript saves only the path of that file. The key is read when it's needed, sent only to that address, and never printed or logged. Plain `http` is accepted only for this computer. If the service isn't running, the recording stops with a message instead of switching to another voice. If you improve the voice on the service, choose it again so cached narration is remade.

A script that names its own `@voice openai:…` keeps it. `@voice auto` follows your choice.

## Script reference

**Settings** (`@key value`, all optional):

| Setting | Default | Notes |
|---|---|---|
| `@mode` | `demo` | `training`: captions on, slower pace, longer pauses. `test`: fast, pass/fail toasts, no UI sounds. |
| `@voice` | `auto` | `kokoro[:af_heart]`, `openai[:coral]`, `elevenlabs[:id or name]`, `piper[:name or file.onnx]`, `service[:name]`, `system[:name]`, `command`, `none` (captions only). `auto` uses the voice chosen with `set_voice`, then `REELSCRIPT_PIPER_VOICE`, then Kokoro's `af_heart` if it is installed, then ElevenLabs, then OpenAI, then a command, then the system voice. |
| `@style` | | Tone direction for OpenAI voices, e.g. `Warm, upbeat product trainer`, or a mood for a voice service. |
| `@speed` | `1` | Speaking rate. |
| | | Written after the first step, `@speed` and `@style` change only the lines below them. `@speed default` and `@style default` go back to the script's setting; `@style off` removes it. |
| `@model NAME` | | The voice's model: a speech service's or OpenAI's/ElevenLabs'. |
| `@viewport` / `@scale` | `1280x720` / `1.5` | Output = viewport × scale. |
| `@captions` | off (on in training) | Burned-in captions. `.srt` and `.vtt` sidecars are always written. |
| `@music FILE [-22]` | | Background bed in dB, auto-ducked. |
| `@lufs` / `@tp` | `-16` / `-1.5` | Use `-14` for YouTube/Spotify-style loudness, `-23` for EBU broadcast. |
| `@format` | `mp4` | `webm` (VP9 + Opus) or `mkv` (H.264 + FLAC lossless). |
| `@master on` | | Also writes a 24-bit WAV master. |
| `@profile NAME` | | Reuses a signed-in browser profile (see `save_login`). |
| `@init FILE` | | JavaScript run in every page before the page's own scripts, e.g. to swap real names and photos for sample ones before anything is drawn. Repeatable; `REELSCRIPT_INIT_SCRIPT` adds one for every script. |
| `@deny REGEX` | | Privacy guard. If text matching it (case ignored) is ever on screen, the render stops and **no video is kept**. Repeatable. |
| `@motion off` | on | By default, whenever nothing else moves, the picture keeps a very slow push-in and ease-back (up to 3%, centred on the cursor), so a static page never looks frozen while the narrator talks. It pauses while the cursor travels and clicks. `off` keeps the camera still unless `zoom` or `pan` move it. |
| `@dark on` | off | Pages see a dark colour-scheme preference. Otherwise they always see light, whatever the computer is set to, so a script looks the same everywhere. |
| `@headed on`, `@pace 1`, `@typing 55`, `@fps 30`, `@crf 16` | | Look and timing. |
| `@onfail stop` | `stop` | `continue` keeps going after a failed step. |
| `@title`, `@out` | | Video title metadata and output name. |

**Steps** (one per line, `#` for comments):

```text
goto URL                     say TEXT          say& TEXT (keep acting while speaking)   sync
play voiceover.wav [caption] click T           dblclick T     hover T
type T "text"  (visible typing)                fill T "text"  (instant)                 press Enter | Control+A
select T "Option"            check T           uncheck T      upload T file.pdf
scroll down 600 | up | right | left | top | bottom | T        wait 1.5s | T | hidden T | url /path | idle
title [3s] Heading | Subtitle  chapter NAME     note T "callout"   note off
highlight T [2s]             spotlight T       spotlight off
zoom T [1.6x]                pan T             zoom off
expect T [visible|hidden|checked|unchecked|enabled|disabled]
expect T text "x"            expect T value "x"            expect url /x    expect text "x"   expect title "x"
shot NAME                    js CODE
```

`js` runs like the browser console: top-level `await` works, and a thrown error fails the step (and stops the render), which makes a handy custom check. `js` lines directly after the first `goto` run before recording starts, so you can hide a cookie or donation banner without it flashing on screen.

**Timing actions to words.** In `say&`, mark words with braces: `say& Click {Closed} to see finished tasks`. The next action after the line waits so that it lands as the narrator says *Closed*; a second `{word}` times the action after that. The time comes from the word's place in the sentence, which is close enough for most voices.

**How `say&` and actions overlap.** `say&` starts its sentence and moves straight on, so the steps written after it run while it is being spoken. The next `say` or `say&` waits until that sentence has finished. So a step written just before the next sentence still runs during the previous one; put `sync` in front of it to make it wait for the sentence to end:

```text
say& Open the report.      |== sentence 1 ==============|
click "Report"             |click|
zoom off                         |zoom off|   ← runs during sentence 1
say& Now the totals.                                     |== sentence 2 ==|

say& Open the report.      |== sentence 1 ==============|
click "Report"             |click|
sync                             (waits)                 |
zoom off                                                 |zoom off|
say& Now the totals.                                              |== sentence 2 ==|
```

`render --timeline` shows exactly when each step and sentence ran (see below).

**The camera.** Pages that change only when clicked look like a slideshow. `zoom T` moves in on an element (it is kept whole in the picture), then pushes in very slowly while the narrator talks; `pan T` moves to another element at the same zoom; `zoom off` goes back. Dialogs and popovers zoom along with the page, and spotlights, highlights and notes stay on their element as it moves. Between camera moves, `@motion` keeps the picture gently moving (on by default).

After encoding, every render checks for stretches of 2 seconds or more where the picture does not change at all, and lists them in its summary (the same measure as `ffmpeg -vf freezedetect=n=0.0005:d=2`).

`title 3s Heading | Subtitle` hides the card after 3 seconds; without a time it stays until the first action, so a spoken intro plays over the card.

Captions, the cursor and the click rings sit above everything the page draws, its own dialogs and popovers included.

**Targets (T)** can be visible text or a label (`"Sign in"`, `Email`), a role plus a name (`button "Save"`, `link "Docs"`, `checkbox "Remember me"`), or a selector (`#id`, `.class`, `tr.dg-row`, `tbody tr`, `[data-testid=save]`, `//xpath`). Names made only of HTML tags are tried as CSS first, then as text, and `css=…` forces CSS. Add `nth=2` for the second match. Open shadow DOM is searched automatically.

`text` checks look for part of the text, ignoring case. `value` checks compare the whole field, and `""` means it must be empty.

`${ENV_NAME}` expands inside values, so passwords and keys stay out of scripts and out of the agent's transcript. In `js` and `goto` lines only upper-case names that are set are replaced, so a JavaScript template string such as `${count}` is left alone.

## Command line (CI)

```powershell
reelscript-mcp render examples/taskly-training.reel --out out/training.mp4
reelscript-mcp check  examples/taskly-test.reel
reelscript-mcp check  examples/tests/5-stage-camera-and-popover.reel --live
reelscript-mcp render examples/tests/7-static-page-motion.reel --timeline
reelscript-mcp stop
reelscript-mcp inspect https://example.com
reelscript-mcp voices
```

`render` and `check` exit with code 1 if any step or `expect` fails, so a test-mode script doubles as a CI check that leaves a video behind. Both first make a quick request to the script's start page and report `start page not reachable: URL` straight away if the server is down.

**Quick dry run.** `check --live` runs the whole script against the real page, waiting for elements and page loads as a render would, but without recording, narration, pauses or typing delays. Use it to debug a script in a minute or two instead of rendering it.

**The video file appears only when it is finished.** While encoding, the video is written as `NAME.mp4.part` and renamed at the end, so if `NAME.mp4` exists, it is complete.

**Timeline.** `render --timeline` (or `timeline: true` in `record_video`) also writes `NAME.timeline.json`. For every step it lists when it started and ended (seconds into the video), when its narration played, and for actions timed to a `{word}`, when the word is spoken, when the click landed and how late it was. It also has the captions, the chapters, the still stretches, and how well the browser kept up while recording (`max_lag_ms`, `stalled_frames`). Use it to measure sync instead of judging it by eye. `--timeline FILE` writes it somewhere else.

**Stopping a render.** `reelscript-mcp stop` stops every render in progress, and `reelscript-mcp stop NAME` only those whose video name contains NAME. Ctrl+C in the terminal does the same for that render. Either way the browser closes, the unfinished files are deleted and no video is written; the MCP server Claude is using keeps running. A render that does not stop within 20 seconds is ended if it was started from the command line. Ending the process some other way also closes its browser, and temporary browser profiles left behind are deleted on the next run. Don't end `reelscript-mcp.exe` by name while Claude is open: that is also Claude's own ReelScript server. If you do, reconnect it with `/mcp`.

## Examples

The scripts in [`examples`](examples) use a small sample app that is included. Its password can be anything:

```powershell
$env:TASKLY_PASSWORD = "anything"
reelscript-mcp render examples/taskly-training.reel --out training.mp4
reelscript-mcp render examples/how-to-use-reelscript.reel --out tutorial.mp4
```

`examples/tests/3-empty-email-FAILS.reel` fails on purpose, to show what a caught bug looks like. `5-stage-camera-and-popover.reel` shows the camera, word timing, a popover and `@init`; `6-privacy-guard-FAILS.reel` shows `@deny` stopping a render; `7-static-page-motion.reel` shows idle motion on a page that never changes by itself.

## Environment

| Variable | Purpose |
|---|---|
| `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `REELSCRIPT_OPENAI_MODEL` (`gpt-4o-mini-tts`), `REELSCRIPT_OPENAI_VOICE` | OpenAI TTS |
| `ELEVENLABS_API_KEY`, `REELSCRIPT_ELEVENLABS_MODEL` (`eleven_multilingual_v2`), `REELSCRIPT_ELEVENLABS_VOICE`, `REELSCRIPT_ELEVENLABS_RATE` (`44100`; `48000` on plans that allow it) | ElevenLabs TTS |
| `REELSCRIPT_PIPER_VOICE` | A [Piper](https://github.com/OHF-Voice/piper1-gpl) voice: the `.onnx` file (its `.onnx.json` must sit beside it), or a folder of voices. Runs offline on the CPU, so narration never leaves the machine. Used as the default narrator until one is chosen with `set_voice`. |
| `REELSCRIPT_PIPER` | The Piper program, if `piper` is not on PATH. Piper runs as a separate program and is not bundled. |
| `REELSCRIPT_KOKORO` | Where Kokoro is installed (default `~/.reelscript/kokoro`). |
| `REELSCRIPT_TTS_COMMAND` | Any other local engine, as a command line. Placeholders: `{text_file}`, `{out}`, `{voice}`. |
| `REELSCRIPT_INIT_SCRIPT` | A JavaScript file run in every page of every script, like `@init`. |
| `REELSCRIPT_HOME` | Settings folder (default `~/.reelscript`). |
| `REELSCRIPT_OUTPUT_DIR` | Default output folder (default `~/Videos/ReelScript`). |
| `REELSCRIPT_BROWSER` | Path to a Chromium-based browser. |
| `FFMPEG_PATH` | Path to ffmpeg. |
| `REELSCRIPT_CACHE` | Cache folder for narration. |

## Limits

- Developed and tested on Windows. macOS and Linux are supported in the code but haven't been tested yet, and neither have the OpenAI and ElevenLabs voices or `webm` output.
- Chromium-based browsers only (Chrome, Edge, Chromium, Brave).
- Recording runs in real time, since it films the live page: a 5-minute video takes at least 5 minutes, plus narration and encoding.
- Records one tab and the page's visuals. The page's own sound (e.g. an embedded video) isn't captured yet. Narration, UI sounds and music are.
- Native `<select>` popups aren't drawn by headless Chrome, so ReelScript sets the value directly and shows a click. Custom dropdowns are clicked for real.

## License

MIT. ffmpeg is used as an external program and isn't bundled, so the binary stays MIT-only.

Kokoro is downloaded by `install-kokoro`, not bundled, and runs as a separate program:

| Part | License |
|---|---|
| [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) model and voices | Apache-2.0 |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) 1.13.8, the program that runs it | Apache-2.0 |
| [onnxruntime](https://github.com/microsoft/onnxruntime), included with sherpa-onnx | MIT |
| [espeak-ng](https://github.com/espeak-ng/espeak-ng), built into sherpa-onnx 1.x to pronounce words missing from Kokoro's dictionary | GPL-3.0 |

sherpa-onnx is held at 1.13.8 because version 2 stopped using espeak-ng and silently skips any word missing from Kokoro's dictionary, such as product names and numbers. Every download is checked against the SHA-256 checksum GitHub published for it.

Only use a voice you have permission to use.
