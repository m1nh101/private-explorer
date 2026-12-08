# Case study: replacing libmpv with a Media Foundation video player

**Result in one line:** while a video plays, the app now uses about half the memory it used
with libmpv (≈235 MB private instead of ≈497 MB), needs no 126 MB DLL, and costs a few
points of one core more CPU than mpv (≈15–19% vs ≈10–13%). The first working version cost
75–90% of a core; finding out why is most of this story.

Branch: `feat/media-foundation`. Code: `desktop/src/video/`, `desktop/src/views/player.rs`.

## 1. Starting point

Private Explorer is an egui app on the glow (OpenGL) renderer. Videos played through libmpv:

- `libmpv-2.dll` (126 MB) had to ship next to the exe, and was loaded at runtime.
- mpv rendered through its OpenGL render API into an FBO texture that egui drew, with the
  player controls painted on top.
- While a video played, the process's private memory rose from ~137 MB to ~497 MB.

The goal was to use what Windows already has, keep the player's UI and behavior
unchanged, and measure the result rather than assume it.

## 2. Design

```
IMFMediaEngine, frame-server mode (D3D11 device + DXGI device manager → DXVA decode)
   │  OnVideoStreamTick() == S_OK → a new frame is due
   ▼  TransferVideoFrame → BGRA D3D11 texture at the size shown on screen
D3D11 texture ──WGL_NV_DX_interop2 (no copy)──► GL texture ─glBlitFramebuffer─► egui texture
            └──fallback: staging copy → Map → glTexSubImage2D ────────────────────┘
```

Choices, and why:

- **`IMFMediaEngine`, not `IMFSourceReader`.** The media engine does source, hardware
  decode, audio (WASAPI) and A/V sync. A source reader would mean writing our own audio
  output and clock for no gain.
- **Frame-server mode.** The engine never draws to a window; we pull frames. That keeps the
  mpv model: the video lands in a texture and egui paints the controls over it.
- **Copy only what is shown.** Frames are scaled on the GPU video processor straight to the
  fitted size, so the black bars around the picture are never copied, and a copy happens
  only when a new frame is due, or after a seek, load or resize.
- **Zero-copy into GL.** `WGL_NV_DX_interop2` lets GL read the D3D11 texture in place; the
  shared object is locked only for one blit, so the decoder can write the next frame while
  egui paints. Where the driver can't share (extension missing, GL on another GPU), frames
  go through a staging texture and `glTexSubImage2D`. `PE_VIDEO_CPU_COPY=1` forces it.
- **Open by byte stream** (`MFCreateFile` + `SetSourceFromByteStream`), not by URL, so `#`,
  `%` and Unicode in paths need no escaping.
- **Everything is per session.** The engine, D3D11 device and GL registrations are dropped
  when the player closes, as mpv's instance was.

Two API details that are easy to get wrong:

- `OnVideoStreamTick` returns `S_FALSE` for "no new frame". The `windows` crate wrapper maps
  every success code to `Ok`, so it is called through the vtable to tell the two apart.
- The `#[implement]` macro for the event callback expands to `::windows_core` paths, so
  `windows-core` has to be a direct dependency.

## 3. A benchmark before any tuning

`desktop/src/video/bench.rs` is an `#[ignore]`d test that drives the same Media Foundation
and D3D11 code headless (no window, no GL) and reports open and seek latency, frames
delivered vs dropped, per-frame copy cost on both paths, CPU, peak memory, and memory after
teardown.

```powershell
$env:PE_BENCH_VIDEO="D:\clips\sample.mp4"
cargo test --release video_bench -- --ignored --nocapture
```

Writing it caught two problems before they reached the app:

1. **Events arrive in batches.** "Metadata loaded" and "can play" came in one batch, and a
   wait that returned on the first match threw the other away. The benchmark now records
   every event of a batch.
2. **In frame-server mode a seek only completes once the app pulls the new frame.** A loop
   that waited for `SEEKED` without calling `OnVideoStreamTick` waited forever. The app
   relies on the same rule: it keeps the UI ticking while a seek is in progress.

Results on a 30 fps, 480×852 MP4 clip (NVIDIA GPU, Windows 11):

| Measure | Result |
|---|---|
| Engine creation | 185 ms |
| Open → metadata | 83 ms |
| Frames dropped at 1× | 0.2% |
| Frame copy, GPU path (p50 / p95) | 0.10 / 0.29 ms |
| Frame copy + CPU readback, fallback path (p50 / p95) | 1.75 / 3.19 ms |
| Exact seek (mean / p95) | 8.4 / 18.0 ms |
| Key-frame seek (mean / p95) | 5.6 / 10.7 ms |

Two more findings:

- **Playback faster than 2× is not a decoder test.** At 4× the engine delivered 4.4 fps
  (98.8% "dropped"): above 2×, Media Foundation shows only key frames. At 2× it delivered
  58 fps with nothing dropped, so the benchmark uses 2× to show decode headroom.
- **Memory left after the first session is not a leak.** After teardown ~94 MB of private
  memory stayed. Five more open/play/close sessions left 90, 88, 82, 79 and 75 MB: it
  shrinks instead of growing, so it is a one-time cost (driver and system libraries loaded
  once), not memory lost per session.

## 4. First version in the app: memory won, CPU lost

Both versions were built optimized (release with debug assertions on, for the test hooks)
and driven the same way through the app's own screenshot and input hooks: open the folder,
play the clip, measure, close the player, measure again.

| | mpv | Media Foundation, first version |
|---|---|---|
| CPU while playing (% of one core) | 16.0% | **74.6%** |
| Private memory while playing | 499 MB | 237 MB |
| Working set while playing | 307 MB | 220 MB |

Memory was better by half. CPU was nearly five times worse. The headless benchmark had
shown the decoder itself was cheap, so the cost had to be in the app.

## 5. Finding the CPU

Each step ruled something out.

**Step 1: count.** A debug-level log line counted, per 5 seconds, the UI frames that
called `render`, the new video frames, and the frames copied to the screen texture:

```
298 renders, 147 new frames, 148 presented
```

The UI redrew 60 times a second for a 30 fps video: every video frame cost two UI frames.

**Step 2: time our own code.** `render()` took 128 ms per 5 s (2.5% of a core), of which
the interop blit was 100 ms. The CPU-copy path cost a little more but showed the same total
problem (83%). The video path was not the cost.

**Step 3: which thread.** Per-thread CPU over 5 seconds:

| | Total | UI thread | Next busiest thread |
|---|---|---|---|
| mpv | 15.0% | 8.8% | 4.4% |
| Media Foundation | 91.7% | **77.5%** | 10.6% |

Media Foundation's own threads were reasonable; the UI thread was not.

**Step 4: inside or outside egui's update?** eframe reports how long `update` took
(`frame.info().cpu_usage`): ~500 ms per 5 s, about 10% of a core. So ~65% of a core was
spent *after* update: painting and swapping buffers.

**Step 5: experiments.** Two temporary switches: skip drawing the video, and force a fixed
repaint interval.

| Variant | Total CPU | UI thread |
|---|---|---|
| As built | 90.3% | 79.4% |
| Video not drawn | 105.6% | 92.8% |
| Repaint every 33 ms | 23.8% | 13.1% |
| Repaint every 16 ms | 106.9% | 94.7% |
| Not drawn + every 33 ms | 19.4% | 13.1% |

Drawing the video changed nothing. The repaint rate changed everything, and not in
proportion: twice the frames cost seven times the CPU. That is the signature of the GL
driver busy-waiting in `SwapBuffers` under vsync when frames are submitted at the display's
refresh rate. mpv's build repainted once per video frame (30/s) and never hit it.

**Step 6: why two repaints per frame?** The player already asked egui to wake it when the
next frame was due by the media clock. A trace of the clock at each repaint:

```
t=6.7975 due=6.8000          ← woke 2.5 ms early: no new frame yet, a wasted repaint
t=6.8140 due=6.8000
  frame pts=6.8000
t=6.8307 due=6.8333          ← early again
t=6.8477 due=6.8333
  frame pts=6.8333
```

Every wake came a few milliseconds before the frame was due.

**Step 7: a wrong guess.** Adding a quarter frame (4–8 ms) of slack changed nothing: still
300 repaints and 76–78% CPU. The early wake wasn't a few milliseconds of jitter.

**Step 8: read the library.** egui 0.33, `Context::request_repaint_after`:

```rust
if let Ok(predicted_frame_time) = Duration::try_from_secs_f32(viewport.input.predicted_dt) {
    // Make it less likely we over-shoot the target:
    delay = delay.saturating_sub(predicted_frame_time);
}
```

egui fires every timed repaint one display frame (`predicted_dt`, 1/60 s) early, and any
delay shorter than a frame becomes an immediate repaint. A request for "the next frame, in
24 ms" fired after ~7 ms, before the frame existed; the following repaint, one vsync later,
found it.

## 6. The fix

Two lines of logic:

1. The player adds `predicted_dt` back before asking egui to wake it
   (`views/player.rs`, `stage_ui`).
2. `Engine::next_repaint` aims a little after the frame is due rather than before. 2 ms
   gave 201 repaints for 151 frames and 23% CPU; 4 ms gave 166–196 repaints for 147 frames
   and 16–21%.

While paused nothing wakes the UI at all (2.5% CPU, the idle app's level).

## 7. Final comparison

Same scenario, optimized builds, two rounds each:

| | mpv (round 1 / 2) | Media Foundation (round 1 / 2) |
|---|---|---|
| CPU while playing, % of one core | 12.5% / 10.2% | 18.6% / 14.5% |
| Private memory while playing (peak) | 498 / 497 MB | 232 / 243 MB |
| Working set while playing | 301 / 299 MB | 209 / 218 MB |
| Private memory after closing the player | 192 / 185 MB | 192 / 202 MB |
| DLL to ship | 126 MB | none |

The whole path from first version to final:

| Version | CPU while playing (% of one core) |
|---|---|
| First version | 74.6% |
| Quarter-frame slack only | 76–78% |
| egui early wake compensated, 2 ms slack | 22–23% |
| Final, 4 ms slack | 14.5–21% |
| mpv, for reference | 10–16% |

Rendering matched mpv: same picture position, size and orientation in screenshots of the
same clip. Seek, pause, autoplay to the next video and the control overlay were checked in
the app, on both the zero-copy and CPU-copy paths.

## 8. What this does not cover

- One machine (NVIDIA GPU, 60 Hz display) and two short 30 fps clips. Not tested: 1080p or
  4K, HEVC/VP9/AV1, 60 fps video, high-refresh displays, AMD or Intel GPUs, laptops with
  two GPUs.
- Media Foundation plays fewer formats than mpv. HEVC, VP9 and AV1 need the free Microsoft
  Store extensions; FLV and Theora don't play. Such files show the existing "can't be
  played" message with **Open in default player**.
- CPU is still a few points of one core above mpv. Some UI frames still find no new video
  frame (166–196 repaints for 147 frames); closing that gap is the next thing to try.

## 9. Lessons

- **Measure the old version the same way as the new one.** The memory win and the CPU loss
  were only visible side by side, built and driven identically.
- **Count before timing.** "Two repaints per video frame" pointed at the cause before any
  profiler did.
- **Rule out your own code first, then stop suspecting it.** Timing `render()` at 2.5% of a
  core moved the search to the frame loop around it.
- **Non-linear cost means a threshold.** 2× the frames for 7× the CPU was the vsync
  busy-wait, not more work.
- **When a timer misbehaves, read the library.** Slack tuned by guesswork didn't help; one
  line in egui's source explained the trace exactly.
- **Benchmarks find correctness bugs too.** The batched events and the seek that needs a
  frame pull were found by the benchmark, before the app could hang on them.
