# Seedpipe desktop HLS worker

**English** · [Русский](https://github.com/lieranderl/seedpipe/blob/main/packaging/hls/README.ru.md)

The `seedpipe-hls` packages for Homebrew (macOS, Linux) and Scoop (Windows)
install the daemon as `seedpipe-hls`, this worker and GStreamer, so the steps
below are only for the release archives and local builds. See
[Desktop browser playback with HLS](https://github.com/lieranderl/seedpipe/blob/main/docs/install.md#desktop-browser-playback-with-hls).

Download the `-hls` archive for your platform from the same Seedpipe
release. It contains `seedpipe` and `seedpipe-hls-worker` side by side.
Install the [GStreamer runtime](https://gstreamer.freedesktop.org/download/)
with the base, good, bad and libav plugins. Keep both Seedpipe executables
in the same directory.

- **macOS:** Use the official universal GStreamer framework installer.
- **Windows:** Use the official MSVC installer for your CPU. Add the
  GStreamer installation's `bin` directory to PATH so Seedpipe can load
  the worker's DLLs.
- **Linux:** Install your distribution's `gstreamer1.0-plugins-base`,
  `gstreamer1.0-plugins-good`, `gstreamer1.0-plugins-bad` and
  `gstreamer1.0-libav` packages (Debian and Ubuntu names). The prebuilt
  workers target glibc 2.39 or later. Older distributions with GStreamer
  1.22 or later can build the worker locally.

Check the runtime with `seedpipe-hls-worker --check` and start
`seedpipe serve --web-ui --web-hls`. Use the platform's executable suffix
and a relative path if the archive's directory is outside PATH. Seedpipe
looks for the worker beside its own executable, then on PATH. Use
`--web-hls=/path/to/seedpipe-hls-worker` to select an explicit executable.

For a local build, install development headers and pkg-config. Run
`make hls-worker` on macOS and Linux, or use CMake:

```sh
cmake -S packaging/hls -B target/hls -DCMAKE_BUILD_TYPE=Release
cmake --build target/hls --config Release
cmake --install target/hls --config Release --prefix worker-install
```

With the official MSVC SDK, pass `-DSEEDPIPE_GSTREAMER_ROOT=<installation>`
to CMake and use the matching target architecture.

In the Web UI, open an MKV from the library and choose **Watch in browser**.
The worker passes H.264 and HEVC video through at the source quality.
HEVC playback requires browser and system decoder support. Choose an
audio track in the player. AAC passes through. AC-3, E-AC-3 and supported
DTS are converted to stereo AAC. Changing audio starts the worker at the
current movie time. Embedded SRT and ASS/SSA text is served as WebVTT.
The browser renders subtitles on the movie timeline. Use the original
stream for styled ASS or image subtitles. Seeking works best with
indexed media and available torrent pieces.
