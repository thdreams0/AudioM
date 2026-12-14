# audioM

A Windows audio mixer in the style of Voicemeeter, with much less to configure.

Windows 10 or 11. Built with Rust and egui. MIT license.

![audioM, with the mic, PC audio, AUX, soundboard and the two buses](assets/photo.png)

## Getting started

- **Just use it:** download `audioM.exe` from [Releases](../../releases). Rust is not needed. The file
  is unsigned, so Windows may warn you: "More info" > "Run anyway".
- **Build it yourself:** double-click `install.bat`. It installs Rust and the Microsoft C++ build tools
  if they are missing (several GB), then builds and opens the app. Or with Rust already installed:
  `cargo build --release --locked`, then run `target\release\audiom.exe`.

## So others can hear you (Discord, Teams, OBS...)

1. Install [VB-CABLE](https://vb-audio.com/Cable/) (free, donationware) and reboot.
2. In audioM press **Refresh devices**. "Virtual Mic (B)" should show `CABLE Input`.
3. In Discord, Teams or OBS choose **CABLE Output** as the microphone.

## Channels

| Channel | What it is |
|---|---|
| Mic | your microphone |
| PC Audio | loopback of your headphones: games, music, videos |
| AUX | any other input |
| Soundboard | audio or video files played into your mic (see Formats) |
| Monitor (A) | what you hear |
| Virtual Mic (B) | what others hear |

Each input routes to **A**, **B** or both. Faders are in dB, meters show peak dBFS.
Every input has a **Balance** control, a **Solo** button and a seven-band **EQ**. While one input is
soloed, the others are silent. Every term has a **!** that explains it. Settings are saved in
`%APPDATA%\audioM\config.json`.

## Presets

A preset keeps the whole mixer under a name: the device of every channel, the faders, mute, solo,
balance, the EQ and the A and B buttons. Type a name and press **Save**; the same name replaces the old
preset. Click a preset to put it back, or the **x** next to it to delete it. The name is lit while the
mixer shows it. audioM starts with no presets: you make your own.

## Soundboard keys

Right-click a sound, choose **Set key...** and press any key: letters, the number row and the number
pad, arrows, `Insert`, `Home`, `End`, `Page Up`, `Page Down`, `F1` to `F24` and the rest. `Escape`,
`Tab` and `Ctrl+C`, `Ctrl+X`, `Ctrl+V` are left to the window. While the sound waits, the line next to
**Stop all** says **any key**. **Stop all** takes a key
the same way. The key shows on
the button, such as `Airhorn  [F1]`. Press the key again to stop the sound. One key plays one sound;
**Clear key** takes it back.

The keys work while another window has the focus, so you can use the soundboard inside a game or a
call. audioM reads those keys with a keyboard hook, which looks at the key and lets every other
program keep it. A key with `Shift`, `Ctrl`, `Alt` or the Windows key does nothing. While audioM
itself has the focus, the window reads the keys, and a text field stops them.

## Equalizer

Each input has its own equalizer of seven bands. A band is one of these:

| Type | What it does |
|---|---|
| Low cut | removes the sound below its frequency |
| Low shelf | lifts or lowers everything below its frequency |
| Bell | lifts or lowers a part around its frequency |
| High shelf | lifts or lowers everything above its frequency |
| High cut | removes the sound above its frequency |

Every band has a frequency, a level (up to 12 dB up or down) and a width (Q). A high Q is a narrow
band. The card of the channel shows the curve; click the curve or **Equalizer** to open the editor.
**Flat** puts all the bands back to the default. Double-click any slider to put it back to its default.

## Formats

- **Built in:** MP3, WAV, AIFF, CAF, FLAC, ALAC, OGG, Opus, AAC, M4A, and the audio of MP4, MOV, MKV and WebM.
- **With FFmpeg** (`winget install ffmpeg`, then restart audioM): WMA, AVI, AMR, AC3, MP2 and most others.

Only the first 10 minutes of a file are loaded.

## Virtual Mic (B) is silent?

1. The "Virtual Mic (B)" device must be `CABLE Input`, with a format line under it and no red text.
2. Press **Test tone** on that channel. In Windows Sound settings > Recording, the `CABLE Output` bar should move.
3. If it moves, the problem is in the other app: choose `CABLE Output` as its microphone and turn off noise
   suppression (Discord's Krisp removes sounds that are not voice).
4. If it does not, press **Copy diagnostics** and share the text.

## Limits

- In a call, "PC Audio" includes the other people's voices, so they would hear an echo.
- The volume of the PC audio you hear is set in Windows (it already plays straight to your headphones).
- No noise suppression and no macros. The soundboard keys work in every program, so a key you pick
  for a sound also does its normal job there.
- No compressor, no spectrum analyser and no dynamic EQ.

## Code

`src/engine.rs` (mixing), `src/eq.rs` (equalizer), `src/audio.rs` (WASAPI), `src/sound.rs`
(file decoding), `src/config.rs` (settings), `src/main.rs` (window). Tests: `cargo test`.
Settings live in `%APPDATA%\audioM\config.json`; there are no other files on disk.

Build: `cargo build --release --locked` (Windows, MSVC toolchain). Check: `cargo check --all-targets`.

## License

MIT. See [LICENSE](LICENSE).
