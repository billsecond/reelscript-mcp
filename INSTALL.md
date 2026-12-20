# Installing ReelScript

These steps are written for an AI agent such as Claude Code to follow, but they work by hand too. To have Claude do it all, paste the prompt from the [README](README.md#let-claude-install-it).

**For the agent:** work through the steps in order. Check first and install only what is missing. Tell the user what you are about to install, and respect any permission prompt or refusal. If a step fails, show the error and fix that before moving on. Do steps 1 to 5 before mentioning voices.

## 1. Check what is already there

| Needed | Windows (PowerShell) | macOS / Linux |
|---|---|---|
| Chrome or Edge | Edge comes with Windows | `google-chrome --version`, or look in `/Applications` |
| ffmpeg | `ffmpeg -version` | `ffmpeg -version` |
| Rust | `cargo --version` | `cargo --version` |
| C++ build tools | `& "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property displayName` prints a name | `cc --version` |

## 2. Install only what is missing

**Windows**

```powershell
winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements
winget install --id Rustlang.Rustup -e --accept-source-agreements --accept-package-agreements
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-source-agreements --accept-package-agreements --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

The C++ build tools are a download of several gigabytes and ask for administrator approval, so tell the user first.

A terminal that was already open doesn't see newly installed programs. Use the full path `$env:USERPROFILE\.cargo\bin\cargo.exe` if `cargo` isn't found. ReelScript finds an ffmpeg installed by winget without help.

**macOS:** `xcode-select --install`, `brew install ffmpeg rustup` and `rustup default stable`

**Linux (Debian/Ubuntu):** `sudo apt install ffmpeg build-essential`, then Rust from <https://rustup.rs>, and Chrome or Chromium

macOS and Linux haven't been tested yet.

## 3. Build and install ReelScript

```powershell
cargo install --git https://github.com/billsecond/reelscript-mcp --locked
```

This takes a few minutes. The program ends up in `.cargo/bin` in the user's home folder (`reelscript-mcp.exe` on Windows).

If it says *Access is denied*, an older ReelScript is in use: ask the user to close other Claude sessions, then run it again. If Windows reports `LNK1104`, set a short build folder first: `$env:CARGO_TARGET_DIR = "C:\t"`.

## 4. Connect it to Claude

Use the program's **full path**, so it works whatever the PATH is. For Claude Code, for all projects:

```powershell
claude mcp add --scope user reelscript -- "$env:USERPROFILE\.cargo\bin\reelscript-mcp.exe"
```

On macOS and Linux the path is `"$HOME/.cargo/bin/reelscript-mcp"`.

If the `claude` command isn't available (for example, only the desktop app is installed), edit `.claude.json` in the user's home folder instead. Make a backup copy first, change nothing else in the file, and check that it is still valid JSON afterwards. Add this inside the top-level `"mcpServers"` object, creating that object if it isn't there:

```json
"reelscript": {
  "type": "stdio",
  "command": "C:\\Users\\NAME\\.cargo\\bin\\reelscript-mcp.exe",
  "args": []
}
```

## 5. Prove it works

Save this as `hello.reel` in a temporary folder:

```text
goto https://example.com
title ReelScript is ready | Installed by Claude
say ReelScript is installed. Just ask Claude for a video.
```

Then record it, using the full path to the program if needed:

```powershell
reelscript-mcp render hello.reel --out hello.mp4
```

Success is a line starting with `✓ video:`. Give the user a link to the video.

Then tell the user to **start a new Claude session**, because a session that is already open doesn't load the new tools. After that they can just ask, for example: *"Make a one-minute training video showing how to search Wikipedia."*

## 6. Offer a better voice

Narration uses the computer's built-in voice until the user chooses another. Ask whether they want to add one now:

| They have | Run |
|---|---|
| A Piper voice (`.onnx` with its `.onnx.json` beside it) | `reelscript-mcp voice "PATH\voice.onnx"`, adding `--piper "PATH\piper.exe"` if Piper isn't on the PATH |
| A speech service, with its address and key in a text file | `reelscript-mcp voice "PATH\key.txt"` |
| Nothing yet | Leave it. They can ask Claude to change the voice at any time |

**For the agent:** pass the path of a key file to the command. Don't open the file, print the key, or copy it anywhere.
