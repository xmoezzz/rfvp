# Embedding RFVP

```toml
[dependencies]
rfvp = { git = "https://github.com/xmoezzz/rfvp", default-features = false, features = ["host-session"] }
```

Commit the host's `Cargo.lock`. Run `cargo update -p rfvp` to
advance this dependency and rerun the [host tests](tests/embedded.rs).
For a multi-engine workspace, keep distinct Git sources for repositories
that contain packages with the same name and version. A local Git URL
also works for testing committed changes.

Use one `RfvpCore` and one implementation of `host_api::RfvpHost` per
game. The host supplies a clock in microseconds, a file system, a renderer
and audio. `host-session` uses the portable VM with a standard-library
host. It does not need a window, a GPU or an audio device.

1. Expose the game through `RfvpFileSystem` and `game_files()`.
   Provide a writable `storage()` per game or `save_storage()` for a
   shared library. Supply `default.ttf` through the file system.
2. Call `core.boot(&mut host, boot)`, forward input with `push_event`
   and call `core.tick(&mut host)`. Check `quit_requested()` after each tick.
   Stop ticking while paused. Call `resume_clock()` before the next tick
   if the host clock advanced during the pause.
3. Read the software frame with `SoftRaster::frame()` or provide your
   own `RfvpRenderer`. Use `SoftAudioMixer` with a host Vorbis decoder
   and pull `mix_frames` interleaved i16 stereo pairs with `mix_next`.
   The example supports PCM and WAV and reports unsupported Vorbis data.
4. Call `core.shutdown(&mut host)` before dropping the host. This flushes
   changed global data without another script instruction. If persistence
   fails the caller can retry. Release the core before its host services.

The core owns the legacy script globals, UI state, random sequence and
clock. Calls on distinct cores can alternate on the same thread. Create
and use each core on its owner thread.

Run the [example](examples/embedded.rs) from the repository root with a
game directory, a separate save directory and a TrueType font.

```sh
cargo run --locked -p rfvp --no-default-features --features host-session --example embedded -- /path/to/game /path/to/saves /path/to/font.ttf
```
