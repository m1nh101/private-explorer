//! Headless performance benchmark of the video pipeline (same `mf`/`d3d` code as the app,
//! without a window or GL). Skipped unless `PE_BENCH_VIDEO` names a file:
//!
//! ```powershell
//! $env:PE_BENCH_VIDEO="D:\clips\sample-1080p.mp4"; $env:PE_BENCH_SECS="20"
//! cargo test --release video_bench -- --ignored --nocapture
//! ```
//!
//! Optional: `PE_BENCH_FAST=1` adds a 2× playback phase (decode headroom),
//! `PE_BENCH_AUDIO=1` plays with sound, `PE_BENCH_OUT=<file.json>` saves the results.
//!
//! Measures open latency, frames delivered vs expected, `TransferVideoFrame` cost
//! (GPU path) and transfer + CPU readback cost (fallback path), seek latency, process CPU,
//! peak working set / private bytes, and what is left after teardown.

use super::{d3d, mf};
use crate::engine::monitor::{process_sample, ProcessSample};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const MIB: f64 = 1024.0 * 1024.0;

#[derive(Default)]
struct Stats(Vec<f64>);

impl Stats {
    fn push(&mut self, v: f64) {
        self.0.push(v);
    }
    fn pct(&self, p: f64) -> f64 {
        if self.0.is_empty() {
            return f64::NAN;
        }
        let mut v = self.0.clone();
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * p).round() as usize]
    }
    fn mean(&self) -> f64 {
        if self.0.is_empty() {
            f64::NAN
        } else {
            self.0.iter().sum::<f64>() / self.0.len() as f64
        }
    }
    fn max(&self) -> f64 {
        self.0.iter().copied().fold(f64::NAN, f64::max)
    }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({ "n": self.0.len(), "mean": self.mean(), "p50": self.pct(0.5), "p95": self.pct(0.95), "max": self.max() })
    }
}

#[derive(Default)]
struct Peak {
    ws: u64,
    private: u64,
}

impl Peak {
    fn sample(&mut self) {
        let s = process_sample();
        self.ws = self.ws.max(s.working_set);
        self.private = self.private.max(s.private_bytes);
    }
}

struct Phase {
    name: &'static str,
    wall_s: f64,
    media_s: f64,
    frames: u32,
    expected: f64,
    transfer_ms: Stats,
    readback_ms: Stats,
    cpu_pct: f64,
}

impl Phase {
    fn dropped_pct(&self) -> f64 {
        if self.expected <= 0.0 {
            0.0
        } else {
            ((self.expected - self.frames as f64) / self.expected * 100.0).max(0.0)
        }
    }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "wall_s": self.wall_s, "media_s": self.media_s, "frames": self.frames,
            "expected_frames": self.expected, "dropped_pct": self.dropped_pct(),
            "fps": self.frames as f64 / self.wall_s, "cpu_pct": self.cpu_pct,
            "transfer_ms": self.transfer_ms.json(), "readback_ms": self.readback_ms.json(),
        })
    }
}

fn cpu_pct(a: ProcessSample, b: ProcessSample, wall: f64) -> f64 {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    (b.cpu_100ns.saturating_sub(a.cpu_100ns) as f64 / 1e7) / wall / cores * 100.0
}

/// Wait for an event matching `want`; panics on a playback error or timeout. Frames are
/// pulled meanwhile, as the app does: in frame-server mode a seek completes only once the
/// new frame has been taken.
fn wait(media: &mf::Media, tex: &ID3D11Texture2D, [w, h]: [u32; 2], want: mf::Event, timeout: Duration) -> Duration {
    let t = Instant::now();
    loop {
        if media.tick().is_some() {
            let _ = media.transfer(tex, w, h);
        }
        for e in media.take_events() {
            if let mf::Event::Failed(m) = &e {
                panic!("playback failed: {m}");
            }
            if e == want {
                return t.elapsed();
            }
        }
        assert!(t.elapsed() < timeout, "timed out waiting for {want:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Copy `src` to the CPU and touch the data: what the fallback path does per frame.
fn readback(dev: &d3d::Device, src: &ID3D11Texture2D, staging: &ID3D11Texture2D) -> u8 {
    unsafe {
        dev.context.CopyResource(staging, src);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        dev.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).expect("Map");
        let b = *(m.pData as *const u8);
        dev.context.Unmap(staging, 0);
        b
    }
}

/// Play for `secs` of wall time, polling for frames the way the app does (twice the frame
/// rate, 4–16 ms), and copy each new frame into `tex` (and to the CPU with `staging`).
#[allow(clippy::too_many_arguments)]
fn play(
    name: &'static str,
    media: &mf::Media,
    dev: &d3d::Device,
    tex: &ID3D11Texture2D,
    [w, h]: [u32; 2],
    staging: Option<&ID3D11Texture2D>,
    secs: f64,
    rate: f64,
    peak: &mut Peak,
) -> Phase {
    media.seek(0.0);
    media.play();
    media.set_rate(rate);
    let _ = media.take_events();
    let (cpu0, t0, m0) = (process_sample(), Instant::now(), media.time());
    let (mut frames, mut last_pts, mut deltas) = (0u32, None::<i64>, Stats::default());
    let (mut transfer_ms, mut readback_ms) = (Stats::default(), Stats::default());
    let mut sink = 0u8;
    // Faster than real time, poll as fast as possible to see how many frames decode keeps up with.
    let turbo = rate > 1.0;
    let mut poll = Duration::from_millis(if turbo { 1 } else { 8 });
    let mut n = 0u32;
    while t0.elapsed().as_secs_f64() < secs && !media.is_ended() {
        if let Some(pts) = media.tick() {
            frames += 1;
            if let Some(l) = last_pts {
                let d = pts - l;
                if d > 0 && d < 2_000_000 {
                    deltas.push(d as f64 / 1e7);
                    if !turbo {
                        poll = Duration::from_secs_f64(deltas.pct(0.5) / 2.0).clamp(Duration::from_millis(4), Duration::from_millis(16));
                    }
                }
            }
            last_pts = Some(pts);
            let t = Instant::now();
            if media.transfer(tex, w, h).is_ok() {
                transfer_ms.push(t.elapsed().as_secs_f64() * 1e3);
                if let Some(st) = staging {
                    let t = Instant::now();
                    sink ^= readback(dev, tex, st);
                    readback_ms.push(t.elapsed().as_secs_f64() * 1e3);
                }
            }
        }
        n += 1;
        if n % 16 == 0 {
            peak.sample();
        }
        std::thread::sleep(poll);
    }
    media.pause();
    std::hint::black_box(sink);
    let wall_s = t0.elapsed().as_secs_f64();
    let media_s = media.time() - m0;
    let frame_s = deltas.pct(0.5);
    let expected = if frame_s.is_finite() && frame_s > 0.0 { media_s / frame_s } else { 0.0 };
    Phase { name, wall_s, media_s, frames, expected, transfer_ms, readback_ms, cpu_pct: cpu_pct(cpu0, process_sample(), wall_s) }
}

fn seeks(media: &mf::Media, tex: &ID3D11Texture2D, size: [u32; 2], duration: f64, fast: bool) -> Stats {
    let mut s = Stats::default();
    media.pause();
    // Spread over the file, out of order (golden-ratio steps).
    for i in 0..10 {
        let t = duration * ((0.1 + i as f64 * 0.618_034) % 0.9);
        let _ = media.take_events();
        let at = Instant::now();
        if fast {
            media.seek_fast(t)
        } else {
            media.seek(t)
        }
        wait(media, tex, size, mf::Event::Seeked, Duration::from_secs(10));
        s.push(at.elapsed().as_secs_f64() * 1e3);
    }
    s
}

#[test]
#[ignore = "needs a video file: set PE_BENCH_VIDEO and run with --ignored"]
fn video_bench() {
    let Some(path) = std::env::var("PE_BENCH_VIDEO").ok().filter(|p| !p.is_empty()) else {
        eprintln!("video_bench: skipped (set PE_BENCH_VIDEO=<video file>)");
        return;
    };
    let secs: f64 = std::env::var("PE_BENCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(15.0);
    let flag = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let base = process_sample();
    let mut peak = Peak::default();
    let t = Instant::now();
    let dev = d3d::Device::new().expect("D3D11 device");
    let media = mf::Media::new(&dev, Arc::new(|| {})).expect("media engine");
    let create_ms = t.elapsed().as_secs_f64() * 1e3;
    media.set_muted(!flag("PE_BENCH_AUDIO"));

    let t = Instant::now();
    media.open(&path).expect("open");
    // Both often arrive in one batch, so watch for them together.
    let (mut loaded_ms, mut canplay_ms) = (None, None);
    while loaded_ms.is_none() || canplay_ms.is_none() {
        for e in media.take_events() {
            let ms = Some(t.elapsed().as_secs_f64() * 1e3);
            match e {
                mf::Event::Loaded => loaded_ms = loaded_ms.or(ms),
                mf::Event::CanPlay => canplay_ms = canplay_ms.or(ms),
                mf::Event::Failed(m) => panic!("playback failed: {m}"),
                _ => {}
            }
        }
        assert!(t.elapsed() < Duration::from_secs(15), "timed out opening the file");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (loaded_ms, canplay_ms) = (loaded_ms.unwrap_or_default(), canplay_ms.unwrap_or_default());
    let size = media.video_size().expect("the file has no video stream");
    let duration = media.duration();
    let tex = dev.target(size[0], size[1]).expect("target texture");
    let staging = dev.staging(size[0], size[1]).expect("staging texture");

    let mut phases = vec![
        play("gpu (zero-copy path)", &media, &dev, &tex, size, None, secs, 1.0, &mut peak),
        play("cpu (readback fallback)", &media, &dev, &tex, size, Some(&staging), secs / 2.0, 1.0, &mut peak),
    ];
    if flag("PE_BENCH_FAST") {
        phases.push(play("gpu at 2x (decode headroom)", &media, &dev, &tex, size, None, secs / 2.0, 2.0, &mut peak));
        media.set_rate(1.0);
    }
    let seek_exact = seeks(&media, &tex, size, duration, false);
    let seek_fast = seeks(&media, &tex, size, duration, true);
    peak.sample();

    drop((tex, staging));
    drop(media);
    drop(dev);
    crate::platform::trim_working_set_soon();
    std::thread::sleep(Duration::from_millis(1500));
    let after = process_sample();

    // Repeated sessions (open, play 1 s, close): private bytes must not keep growing, or
    // something leaks per session. The first session pays one-time costs (driver, MF DLLs).
    let cycles: usize = std::env::var("PE_BENCH_CYCLES").ok().and_then(|s| s.parse().ok()).unwrap_or(3);
    let mut cycle_private = Vec::new();
    for _ in 0..cycles {
        {
            let dev = d3d::Device::new().expect("D3D11 device");
            let media = mf::Media::new(&dev, Arc::new(|| {})).expect("media engine");
            media.set_muted(true);
            media.open(&path).expect("open");
            let tex = dev.target(size[0], size[1]).expect("target texture");
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(1) {
                if media.tick().is_some() {
                    let _ = media.transfer(&tex, size[0], size[1]);
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        cycle_private.push(process_sample().private_bytes);
    }

    // ---- report ----
    println!("\n== video_bench: {path}");
    println!("video {}x{}, {:.1} s", size[0], size[1], duration);
    println!("engine create {create_ms:.1} ms | open → metadata {loaded_ms:.1} ms | open → can play {canplay_ms:.1} ms");
    println!(
        "\n{:<28} {:>7} {:>8} {:>8} {:>6} {:>10} {:>10} {:>10} {:>10}",
        "phase", "frames", "fps", "dropped", "cpu%", "xfer p50", "xfer p95", "read p50", "read p95"
    );
    for p in &phases {
        println!(
            "{:<28} {:>7} {:>8.2} {:>7.1}% {:>6.1} {:>8.3}ms {:>8.3}ms {:>8.3}ms {:>8.3}ms",
            p.name,
            p.frames,
            p.frames as f64 / p.wall_s,
            p.dropped_pct(),
            p.cpu_pct,
            p.transfer_ms.pct(0.5),
            p.transfer_ms.pct(0.95),
            p.readback_ms.pct(0.5),
            p.readback_ms.pct(0.95),
        );
    }
    println!(
        "\nseek exact  mean {:.1} ms, p95 {:.1} ms | seek key-frame  mean {:.1} ms, p95 {:.1} ms",
        seek_exact.mean(),
        seek_exact.pct(0.95),
        seek_fast.mean(),
        seek_fast.pct(0.95)
    );
    println!(
        "memory (MiB)  working set: base {:.1}, peak {:.1}, after teardown {:.1} | private: base {:.1}, peak {:.1}, after teardown {:.1}",
        base.working_set as f64 / MIB,
        peak.ws as f64 / MIB,
        after.working_set as f64 / MIB,
        base.private_bytes as f64 / MIB,
        peak.private as f64 / MIB,
        after.private_bytes as f64 / MIB,
    );

    if !cycle_private.is_empty() {
        let v: Vec<String> = cycle_private.iter().map(|b| format!("{:.1}", *b as f64 / MIB)).collect();
        println!("private bytes after each further session (MiB): {}", v.join(", "));
    }

    if let Some(out) = std::env::var_os("PE_BENCH_OUT") {
        let j = serde_json::json!({
            "file": path, "width": size[0], "height": size[1], "duration_s": duration,
            "create_ms": create_ms, "loaded_ms": loaded_ms, "canplay_ms": canplay_ms,
            "phases": phases.iter().map(|p| (p.name.to_string(), p.json())).collect::<serde_json::Map<_, _>>(),
            "cycle_private": cycle_private,
            "seek_exact_ms": seek_exact.json(), "seek_fast_ms": seek_fast.json(),
            "memory": {
                "base_ws": base.working_set, "peak_ws": peak.ws, "after_ws": after.working_set,
                "base_private": base.private_bytes, "peak_private": peak.private, "after_private": after.private_bytes,
            },
        });
        std::fs::write(&out, serde_json::to_string_pretty(&j).unwrap()).expect("write PE_BENCH_OUT");
        println!("saved {}", std::path::Path::new(&out).display());
    }

    assert!(phases[0].frames > 0, "no frames were delivered");
}
