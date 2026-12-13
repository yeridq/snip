<h1 align="center">Snip</h1>

<p align="center">
  Screenshots, screen recording, and instant replay for Windows.
</p>

<p align="center">
  <a href="https://github.com/yeridq/snip/releases/latest/download/snip.exe"><strong>Download Snip for Windows (x64)</strong></a>
  · <a href="https://github.com/yeridq/snip/releases">Release notes</a>
</p>

<p align="center">
  <a href="public/snip-intro.mp4?raw=1"><img src="./docs/media/pink-sheep-preview.webp?raw=true" width="560" alt="Snip captures a pink sheep in Minecraft and turns it into the app icon"></a>
</p>

## Uninstall

Open **Settings → General** in Snip and select **Uninstall…**. Finish recording and save any replay you want to keep first. Snip closes, removes the running copy, turns off startup and restores Windows snipping shortcuts. Your library, screenshots, recordings and saved clips stay on disk.

If you used the installer script, you can also remove Snip from **Windows Settings → Apps → Installed apps**.

## Default shortcuts

| Action | Shortcut | Requires |
| --- | --- | --- |
| Take a screenshot | <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd> or <kbd>PrtSc</kbd> | Windows integration |
| Start or stop recording | <kbd>Ctrl</kbd> + <kbd>]</kbd> | None |
| Select a recording area | <kbd>Win</kbd> + <kbd>Shift</kbd> + <kbd>R</kbd> | Windows integration |
| Save a replay | <kbd>Alt</kbd> + <kbd>F10</kbd> | Replay enabled in **Settings → Clips** |

Change keybinds in **Settings → Shortcuts**.

<details>
<summary><strong>System requirements</strong></summary>

- Windows with Microsoft Edge WebView2 Runtime
- Hardware video encoder for recording and instant replay (NVIDIA NVENC, AMD AMF, or Intel Quick Sync)

</details>

<details>
<summary><strong>How recording works</strong></summary>

Snip uses DXGI Desktop Duplication for display capture and Windows Graphics Capture for individual windows or when desktop duplication is unavailable. The GPU converts frames to NV12 for hardware encoding through Media Foundation. Supported encoders include NVIDIA NVENC, AMD AMF, and Intel Quick Sync.

Game mode hides the recording bar and notifications over fullscreen games. Short sounds confirm recording and replay actions. The gallery closes during recording to free memory. Under **Settings → Performance**, you can adjust GPU priority for manual recording.

Replay uses a fixed-size ring file. A compatible full-display recording can share an **Always** replay session. Higher resolution, frame rate, and quality increase GPU or storage requirements.

</details>
