//! Thumbnail textures for the grid, Spotlight and the playlist.
//!
//! Tiles ask for a thumbnail every frame they are visible. A request that is not asked
//! for again in the next frame (the tile scrolled away) is aborted, which drops the
//! worker's reply channel, so the Shell render is skipped if it has not started. Ready
//! textures are kept in an LRU of [`MAX_TEXTURES`].

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use crate::engine::Core;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

const MAX_TEXTURES: usize = 1500;
/// At most this many renders in flight (the server queue holds 512).
const MAX_IN_FLIGHT: usize = 96;
const BUSY_RETRY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    pub id: i64,
    pub px: u32,
    pub mtime: i64,
    pub size: i64,
}

enum Slot {
    Loading { task: JoinHandle<()>, used: u64 },
    Ready { tex: TextureHandle, used: u64 },
    Failed,
    Busy { until: Instant },
}

pub enum Thumb<'a> {
    Ready(&'a TextureHandle),
    Loading,
    Failed,
}

enum Done {
    Ok(TextureHandle),
    Failed,
    Busy,
}

pub struct Thumbs {
    core: Core,
    rt: Handle,
    ctx: egui::Context,
    tx: Sender<(Key, Done)>,
    rx: Receiver<(Key, Done)>,
    map: HashMap<Key, Slot>,
    frame: u64,
}

impl Thumbs {
    pub fn new(core: Core, rt: Handle, ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Thumbs { core, rt, ctx, tx, rx, map: HashMap::new(), frame: 0 }
    }

    /// Requested pixel size for an on-screen box of `points` (96 or 256, the two sizes the engine renders).
    pub fn px_for(points: f32, ppp: f32) -> u32 {
        if points * ppp <= 96.0 {
            96
        } else {
            256
        }
    }

    pub fn get(&mut self, key: Key) -> Thumb<'_> {
        let frame = self.frame;
        let in_flight = self.map.values().filter(|s| matches!(s, Slot::Loading { .. })).count();
        let start = match self.map.get_mut(&key) {
            None => true,
            Some(Slot::Busy { until }) => Instant::now() >= *until,
            Some(Slot::Loading { used, .. }) | Some(Slot::Ready { used, .. }) => {
                *used = frame;
                false
            }
            Some(Slot::Failed) => false,
        };
        if start {
            if in_flight >= MAX_IN_FLIGHT {
                self.ctx.request_repaint_after(Duration::from_millis(50));
                return Thumb::Loading;
            }
            let task = self.spawn(key);
            self.map.insert(key, Slot::Loading { task, used: frame });
        }
        match self.map.get(&key) {
            Some(Slot::Ready { tex, .. }) => Thumb::Ready(tex),
            Some(Slot::Failed) => Thumb::Failed,
            _ => Thumb::Loading,
        }
    }

    fn spawn(&self, key: Key) -> JoinHandle<()> {
        let (core, tx, ctx) = (self.core.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let done = load(&core, &ctx, key).await;
            let _ = tx.send((key, done));
            ctx.request_repaint();
        })
    }

    /// Renders still in flight or waiting to be retried.
    pub fn busy(&self) -> bool {
        self.map.values().any(|s| matches!(s, Slot::Loading { .. } | Slot::Busy { .. }))
    }

    /// Call once per frame after drawing: apply results, cancel unused requests, evict.
    /// Returns how many results arrived.
    pub fn end_frame(&mut self) -> usize {
        let mut arrived = 0;
        while let Ok((key, done)) = self.rx.try_recv() {
            arrived += 1;
            if let Some(Slot::Loading { used, .. }) = self.map.get(&key) {
                let used = *used;
                let slot = match done {
                    Done::Ok(tex) => Slot::Ready { tex, used },
                    Done::Failed => Slot::Failed,
                    Done::Busy => {
                        self.ctx.request_repaint_after(BUSY_RETRY);
                        Slot::Busy { until: Instant::now() + BUSY_RETRY }
                    }
                };
                self.map.insert(key, slot);
            }
        }
        let frame = self.frame;
        self.map.retain(|_, s| match s {
            Slot::Loading { task, used } if *used < frame => {
                task.abort();
                false
            }
            _ => true,
        });
        let ready = self.map.values().filter(|s| matches!(s, Slot::Ready { .. })).count();
        if ready > MAX_TEXTURES {
            let mut ages: Vec<(u64, Key)> = self
                .map
                .iter()
                .filter_map(|(k, s)| match s {
                    Slot::Ready { used, .. } => Some((*used, *k)),
                    _ => None,
                })
                .collect();
            ages.sort_unstable_by_key(|a| a.0);
            for (_, k) in ages.into_iter().take(ready - MAX_TEXTURES * 9 / 10) {
                self.map.remove(&k);
            }
        }
        if self.map.len() > MAX_TEXTURES * 4 {
            self.map.retain(|_, s| !matches!(s, Slot::Failed | Slot::Busy { .. }));
        }
        self.frame += 1;
        arrived
    }
}

async fn load(core: &Core, ctx: &egui::Context, key: Key) -> Done {
    let c = core.clone();
    let entry = match tokio::task::spawn_blocking(move || c.get(key.id)).await {
        Ok(Ok(Some(e))) if !e.is_dir => e,
        _ => return Done::Failed,
    };
    match core.thumb(&entry, key.px).await {
        Ok(bytes) => {
            let img = tokio::task::spawn_blocking(move || decode(&bytes)).await.ok().flatten();
            match img {
                Some(img) => Done::Ok(ctx.load_texture(format!("thumb-{}-{}", key.id, key.px), img, TextureOptions::LINEAR)),
                None => Done::Failed,
            }
        }
        Err(e) if e.to_string() == "busy" => Done::Busy,
        Err(e) => {
            tracing::debug!("thumbnail {}: {e:#}", entry.path);
            Done::Failed
        }
    }
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::WebP).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw()))
}
