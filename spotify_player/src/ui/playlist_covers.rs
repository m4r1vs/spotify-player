//! Cover images for the Playlists page grid.
//!
//! Every cover is encoded once per grid cell size, on background workers, into a
//! [`SlicedProtocol`]. Scrolling then only changes which rows of an already encoded image are
//! shown: with the Kitty protocol an image is sent to the terminal once (as a PNG, ahead of it
//! scrolling into view where possible), and later frames only move its text placeholders.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    num::NonZeroU16,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Weak,
    },
    time::{Duration, Instant},
};

use anyhow::Context as _;
use base64::Engine as _;
use image::{
    codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder},
    DynamicImage, ImageEncoder as _,
};
use ratatui::{
    buffer::{Buffer, CellDiffOption},
    layout::{Position, Rect, Size},
    widgets::Widget,
};
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::kitty::Kitty,
    sliced::{SignedPosition, SlicedImage, SlicedProtocol},
    Resize,
};

use crate::{
    client::ClientRequest,
    config::AppConfig,
    state::{AppData, State},
};

const ENCODE_WORKERS: usize = 2;
/// How long to wait for a requested cover image before asking the client for it again.
const IMAGE_REQUEST_RETRY: Duration = Duration::from_secs(10);
/// Approximate memory kept for encoded covers. Kitty covers count the decoded image the terminal
/// holds.
const MEMORY_BUDGET: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;
/// Cap on new Kitty image data sent per frame for visible covers (at least one cover always goes
/// through). A row of unseen covers then arrives over a few frames instead of stalling one.
const TRANSMIT_BUDGET: usize = 1024 * 1024;
/// Lower cap for sending covers just outside the view ahead of time, so preloading costs about one
/// cover per frame and never stalls scrolling.
const PRETRANSMIT_BUDGET: usize = 256 * 1024;

/// Geometry of the Playlists page grid, in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridLayout {
    pub items_per_row: usize,
    pub item_width: u16,
    pub img_cols: u16,
    pub img_rows: u16,
    /// Cover, title and one blank row.
    pub item_height: u16,
    /// Offset that centres the grid horizontally.
    pub left_margin: u16,
}

impl GridLayout {
    pub fn new(inner: Rect, font_ratio: f32, config: &AppConfig) -> Self {
        let base_img_length = if config.cover_img_length > 0 {
            config.cover_img_length as u16
        } else {
            (config.cover_img_width as f32 / font_ratio).round() as u16
        };

        // increase items per row by sqrt(2) to approximately double the number of items per page
        let items_per_row = (f32::from((inner.width / (base_img_length + 2)).max(1)) * 1.414)
            .round()
            .max(1.0) as usize;
        let item_width = inner.width / items_per_row as u16;
        let img_cols = item_width.saturating_sub(2);
        let img_rows = (f32::from(img_cols) * font_ratio).round() as u16;
        let content_width = (items_per_row as u16).saturating_sub(1) * item_width + img_cols;

        Self {
            items_per_row,
            item_width,
            img_cols,
            img_rows,
            item_height: img_rows + 2,
            left_margin: inner.width.saturating_sub(content_width) / 2,
        }
    }
}

/// Everything an encoded cover depends on. Covers encoded for another key are unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellKey {
    size: Size,
    font_size: (u16, u16),
    protocol: ProtocolType,
}

struct CoverEntry {
    proto: SlicedProtocol,
    kitty_id: Option<u32>,
    /// Kitty image data, until it is sent to the terminal.
    transmit: Option<String>,
    bytes: usize,
    last_used: u64,
}

struct EncodedCover {
    proto: SlicedProtocol,
    transmit: Option<String>,
    /// Approximate memory held for the cover, by us or (for Kitty) by the terminal.
    bytes: usize,
}

struct Job {
    generation: u64,
    url: String,
    key: CellKey,
    picker: Picker,
    kitty_id: u32,
}

struct Encoded {
    generation: u64,
    url: String,
    kitty_id: u32,
    /// `None` if the source image left the image cache before the job ran.
    result: anyhow::Result<Option<EncodedCover>>,
}

struct Encoder {
    jobs: flume::Sender<Job>,
    results: flume::Receiver<Encoded>,
    /// Lets workers skip jobs queued before the cell size last changed.
    generation: Arc<AtomicU64>,
}

impl Encoder {
    fn spawn(state: &Weak<State>, generation: u64) -> Self {
        let (jobs, job_rx) = flume::unbounded::<Job>();
        let (result_tx, results) = flume::unbounded();
        let generation = Arc::new(AtomicU64::new(generation));
        for _ in 0..ENCODE_WORKERS {
            let (job_rx, result_tx, state, generation) = (
                job_rx.clone(),
                result_tx.clone(),
                state.clone(),
                generation.clone(),
            );
            std::thread::spawn(move || {
                // exits once the store (and with it the job sender) is dropped
                while let Ok(job) = job_rx.recv() {
                    if job.generation != generation.load(Ordering::Relaxed) {
                        continue;
                    }
                    // the weak reference keeps workers from holding the app state alive
                    let Some(state) = state.upgrade() else { break };
                    let image = state.data.read().caches.images.get(&job.url).cloned();
                    drop(state);
                    let result = image.map(|img| encode(&job, &img)).transpose();
                    let done = Encoded {
                        generation: job.generation,
                        url: job.url,
                        kitty_id: job.kitty_id,
                        result,
                    };
                    if result_tx.send(done).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            jobs,
            results,
            generation,
        }
    }
}

/// Stretch `img` to exactly fill the cover cells (so no padding shows) and encode it for the
/// picker's protocol.
fn encode(job: &Job, img: &DynamicImage) -> anyhow::Result<EncodedCover> {
    let (font_w, font_h) = job.key.font_size;
    let size = job.key.size;
    let (px_w, px_h) = (
        u32::from(size.width) * u32::from(font_w),
        u32::from(size.height) * u32::from(font_h),
    );
    let stretched = img.resize_exact(px_w, px_h, image::imageops::FilterType::Triangle);
    let rgba_bytes = px_w as usize * px_h as usize * 4;

    if job.key.protocol == ProtocolType::Kitty {
        let is_tmux = is_tmux();
        let transmit = kitty_transmit(&stretched, job.kitty_id, is_tmux)?;
        // `ratatui-image` would send the image itself on first render, as raw RGBA (about 3x the
        // size of the PNG). Its protocol only draws the placeholders here: it gets a dummy image,
        // whose one-time transmit is used up by rendering once off screen.
        let kitty = Kitty::new(DynamicImage::new_rgb8(1, 1), size, job.kitty_id, is_tmux)
            .context("encode kitty cover image")?;
        let proto = SlicedProtocol::Kitty(kitty);
        let mut scratch = Buffer::empty(Rect::new(0, 0, 1, 1));
        SlicedImage::new(&proto, SignedPosition { x: 0, y: 0 }).render(scratch.area, &mut scratch);
        // the terminal holds the decoded image
        Ok(EncodedCover {
            proto,
            transmit: Some(transmit),
            bytes: rgba_bytes,
        })
    } else {
        let proto =
            SlicedProtocol::new_with_resize(&job.picker, stretched, size, Resize::Fit(None))
                .context("encode cover image")?;
        Ok(EncodedCover {
            proto,
            transmit: None,
            bytes: rgba_bytes,
        })
    }
}

/// Kitty command uploading `img` as a PNG with a virtual placement (`U=1`): nothing shows until
/// unicode placeholders reference `id`.
fn kitty_transmit(img: &DynamicImage, id: u32, is_tmux: bool) -> anyhow::Result<String> {
    let rgb = img.to_rgb8();
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Adaptive)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .context("encode kitty cover image to PNG")?;
    let data = base64::engine::general_purpose::STANDARD.encode(&png);

    let (start, escape, end) = if is_tmux {
        ("\x1bPtmux;", "\x1b\x1b", "\x1b\\")
    } else {
        ("", "\x1b", "")
    };
    // the protocol allows at most 4096 bytes of base64 data per chunk; base64 is ASCII, so any
    // split is on a char boundary
    let n_chunks = data.len().div_ceil(4096);
    let mut out = String::with_capacity(data.len() + n_chunks * 40);
    for i in 0..n_chunks {
        let chunk = &data[i * 4096..data.len().min((i + 1) * 4096)];
        out.push_str(start);
        write!(out, "{escape}_Gq=2,")?;
        if i == 0 {
            write!(out, "a=T,U=1,f=100,t=d,i={id},")?;
        }
        let more = u8::from(i + 1 < n_chunks);
        write!(out, "m={more};{chunk}{escape}\\{end}")?;
    }
    Ok(out)
}

/// Same check `ratatui-image` uses to decide whether to wrap escapes for tmux passthrough.
fn is_tmux() -> bool {
    std::env::var("TERM").is_ok_and(|term| term.starts_with("tmux"))
        || std::env::var("TERM_PROGRAM").is_ok_and(|program| program == "tmux")
}

fn kitty_delete(id: u32) -> String {
    if is_tmux() {
        format!("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\")
    } else {
        format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
    }
}

/// Encoded covers for the Playlists page, keyed by image URL.
#[derive(Default)]
pub struct CoverStore {
    key: Option<CellKey>,
    generation: u64,
    frame: u64,
    entries: HashMap<String, CoverEntry>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    requested_images: HashMap<String, Instant>,
    /// Kitty image data sent during the current frame.
    frame_sent_bytes: usize,
    /// Kitty image data to send to the terminal with the current frame.
    pending_transmits: String,
    pending_deletes: Vec<u32>,
    next_kitty_id: u32,
    encoder: Option<Encoder>,
    /// Total number of covers encoded so far.
    pub encoded: usize,
}

impl std::fmt::Debug for CoverStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverStore")
            .field("key", &self.key)
            .field("entries", &self.entries.len())
            .field("pending", &self.pending.len())
            .field("encoded", &self.encoded)
            .finish_non_exhaustive()
    }
}

impl CoverStore {
    /// Drop every encoded cover, e.g. when the terminal is resized.
    pub fn clear(&mut self) {
        self.generation += 1;
        if let Some(encoder) = &self.encoder {
            encoder.generation.store(self.generation, Ordering::Relaxed);
        }
        self.pending.clear();
        self.failed.clear();
        self.pending_transmits.clear();
        // covers never sent to the terminal have nothing to delete
        self.pending_deletes.extend(
            self.entries
                .drain()
                .filter(|(_, e)| e.transmit.is_none())
                .filter_map(|(_, e)| e.kitty_id),
        );
    }

    /// Whether covers are still being encoded.
    #[cfg(test)]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Start a frame: switch to the grid's current cover size and collect finished encodes.
    pub fn begin_frame(&mut self, state: &Arc<State>, picker: &Picker, cover_size: Size) {
        self.frame += 1;
        self.frame_sent_bytes = 0;
        let font_size = picker.font_size();
        let key = CellKey {
            size: cover_size,
            font_size: (font_size.width.max(1), font_size.height.max(1)),
            protocol: picker.protocol_type(),
        };
        if self.key != Some(key) {
            self.clear();
            self.key = Some(key);
        }
        if self.encoder.is_none() {
            self.next_kitty_id = rand::random::<u32>() % 0x00f0_0000 + 1;
            self.encoder = Some(Encoder::spawn(&Arc::downgrade(state), self.generation));
        }

        let Some(encoder) = &self.encoder else { return };
        while let Ok(done) = encoder.results.try_recv() {
            if done.generation != self.generation {
                continue;
            }
            self.pending.remove(&done.url);
            match done.result {
                Ok(Some(cover)) => {
                    self.encoded += 1;
                    let kitty_id =
                        matches!(cover.proto, SlicedProtocol::Kitty(_)).then_some(done.kitty_id);
                    self.entries.insert(
                        done.url,
                        CoverEntry {
                            proto: cover.proto,
                            kitty_id,
                            transmit: cover.transmit,
                            bytes: cover.bytes,
                            last_used: self.frame,
                        },
                    );
                }
                // the source image was evicted meanwhile; `request` will load it again
                Ok(None) => {}
                Err(err) => {
                    tracing::error!("Failed to encode playlist cover {}: {err:#}", done.url);
                    self.failed.insert(done.url);
                }
            }
        }
    }

    /// Make sure the cover for `url` is (being) prepared. Request visible covers before
    /// prefetched ones: at most `max_pending` encodes are queued at a time.
    pub fn request(
        &mut self,
        data: &AppData,
        client: &flume::Sender<ClientRequest>,
        picker: &Picker,
        url: &str,
        max_pending: usize,
    ) {
        if let Some(entry) = self.entries.get_mut(url) {
            entry.last_used = self.frame;
            return;
        }
        if self.pending.contains(url) || self.failed.contains(url) {
            return;
        }
        if !data.caches.images.contains_key(url) {
            let due = self
                .requested_images
                .get(url)
                .is_none_or(|at| at.elapsed() >= IMAGE_REQUEST_RETRY);
            if due {
                client
                    .send(ClientRequest::LoadImage(url.to_string()))
                    .unwrap_or_default();
                self.requested_images
                    .insert(url.to_string(), Instant::now());
            }
            return;
        }
        if self.pending.len() >= max_pending {
            return;
        }
        let (Some(key), Some(encoder)) = (self.key, &self.encoder) else {
            return;
        };
        let job = Job {
            generation: self.generation,
            url: url.to_string(),
            key,
            picker: picker.clone(),
            kitty_id: self.next_kitty_id,
        };
        self.next_kitty_id = self.next_kitty_id.wrapping_add(1).max(1);
        if encoder.jobs.send(job).is_ok() {
            self.pending.insert(url.to_string());
        }
    }

    /// Render the cover for `url` at `pos` (relative to `clip`, may be negative) into `clip`.
    /// Rows outside `clip` are skipped. Covers that aren't ready yet are left blank.
    pub fn render(&mut self, buf: &mut Buffer, url: &str, clip: Rect, pos: SignedPosition) {
        let Some(entry) = self.entries.get_mut(url) else {
            return;
        };
        entry.last_used = self.frame;

        let height = entry.proto.size().height;
        let on_screen =
            i32::from(pos.y) < i32::from(clip.height) && i32::from(pos.y) + i32::from(height) > 0;
        if on_screen && !self.transmit(url, TRANSMIT_BUDGET) {
            return;
        }
        if let Some(entry) = self.entries.get(url) {
            SlicedImage::new(&entry.proto, pos).render(clip, buf);
        }
    }

    /// Send the cover for `url` to the terminal before it scrolls into view, if this frame's
    /// budget allows. Call after rendering the visible covers, which take priority.
    pub fn pretransmit(&mut self, url: &str) {
        self.transmit(url, PRETRANSMIT_BUDGET);
    }

    /// Queue the cover's image data for this frame unless that exceeds `budget`. Returns whether
    /// the terminal has (or is about to receive) the image.
    fn transmit(&mut self, url: &str, budget: usize) -> bool {
        let Some(entry) = self.entries.get_mut(url) else {
            return false;
        };
        let Some(len) = entry.transmit.as_ref().map(String::len) else {
            return true;
        };
        if self.frame_sent_bytes > 0 && self.frame_sent_bytes + len > budget {
            return false;
        }
        self.frame_sent_bytes += len;
        self.pending_transmits.extend(entry.transmit.take());
        true
    }

    /// Finish a frame: evict covers not used recently (keeping at least `keep`), and send the
    /// terminal this frame's Kitty images and deletions of evicted ones, via the cell at `anchor`.
    pub fn end_frame(&mut self, buf: &mut Buffer, anchor: Position, keep: usize) {
        let limit = MAX_ENTRIES.max(keep);
        let mut total: usize = self.entries.values().map(|e| e.bytes).sum();
        while self.entries.len() > keep && (total > MEMORY_BUDGET || self.entries.len() > limit) {
            let Some(url) = self
                .entries
                .iter()
                .filter(|(_, e)| e.last_used < self.frame)
                .min_by_key(|(_, e)| e.last_used)
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&url) {
                total -= entry.bytes;
                if entry.transmit.is_none() {
                    self.pending_deletes.extend(entry.kitty_id);
                }
            }
        }

        if self.pending_deletes.is_empty() && self.pending_transmits.is_empty() {
            return;
        }
        if let Some(cell) = buf.cell_mut(anchor) {
            // deletes go first in case a new image reuses an evicted id; the anchor precedes all
            // cover cells, so images arrive before the placeholders showing them
            let mut symbol: String = self.pending_deletes.drain(..).map(kitty_delete).collect();
            symbol.push_str(&self.pending_transmits);
            self.pending_transmits.clear();
            symbol.push_str(cell.symbol());
            // the escapes take no space on screen; without this ratatui would compute a width
            // from their text and skip the cells after the anchor
            cell.set_symbol(&symbol)
                .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::MIN));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise_image() -> DynamicImage {
        // incompressible enough that the PNG needs several chunks
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(96, 64, |x, y| {
            let v = (x * 7919 + y * 104_729) ^ (x * y);
            image::Rgb([v as u8, (v >> 8) as u8, (v >> 16) as u8])
        }))
    }

    #[test]
    fn kitty_transmit_is_a_chunked_png_upload() {
        let img = noise_image();
        let transmit = kitty_transmit(&img, 4242, false).unwrap();

        let commands: Vec<&str> = transmit
            .split("\x1b_G")
            .skip(1)
            .map(|c| c.strip_suffix("\x1b\\").expect("command is terminated"))
            .collect();
        assert!(commands.len() > 1, "expected a chunked upload");
        let mut data = String::new();
        for (i, command) in commands.iter().enumerate() {
            let (keys, payload) = command.split_once(';').unwrap();
            let last = i + 1 == commands.len();
            let expected = match (i, last) {
                (0, _) => "q=2,a=T,U=1,f=100,t=d,i=4242,m=1",
                (_, false) => "q=2,m=1",
                (_, true) => "q=2,m=0",
            };
            assert_eq!(keys, expected, "keys of chunk {i}");
            assert!(payload.len() <= 4096, "chunk {i} is too large");
            data.push_str(payload);
        }

        let png = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
        assert_eq!(decoded.to_rgb8(), img.to_rgb8());
    }

    #[test]
    fn kitty_transmit_wraps_every_chunk_for_tmux() {
        let img = noise_image();
        let plain = kitty_transmit(&img, 4242, false).unwrap();
        let tmux = kitty_transmit(&img, 4242, true).unwrap();

        let mut wrapped = String::new();
        for command in plain.split_inclusive("\x1b\\") {
            wrapped.push_str("\x1bPtmux;");
            wrapped.push_str(&command.replace('\x1b', "\x1b\x1b"));
            wrapped.push_str("\x1b\\");
        }
        assert_eq!(tmux, wrapped);
    }
}
