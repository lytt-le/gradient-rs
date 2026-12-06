//! PNG export (lossless — no compression artefacts) and project files.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

use crate::model::Document;
use crate::render::{self, Depth};

pub fn write_png(path: &Path, w: u32, h: u32, depth: Depth, data: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(match depth {
        Depth::Eight => png::BitDepth::Eight,
        Depth::Sixteen => png::BitDepth::Sixteen,
    });
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    enc.set_compression(png::Compression::Balanced);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(data).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}

/// A full-resolution export running on a background thread.
pub struct ExportJob {
    pub path: PathBuf,
    pub rows_total: u32,
    pub rows_done: Arc<AtomicU32>,
    handle: Option<JoinHandle<Result<(), String>>>,
}

impl ExportJob {
    pub fn start(doc: Document, path: PathBuf, depth: Depth) -> Self {
        let rows_done = Arc::new(AtomicU32::new(0));
        let (w, h) = (doc.width, doc.height);
        let progress = rows_done.clone();
        let out = path.clone();
        let handle = std::thread::spawn(move || {
            let data = render::render(&doc, w, h, depth, Some(&progress));
            write_png(&out, w, h, depth, &data)
        });
        Self { path, rows_total: h, rows_done, handle: Some(handle) }
    }

    pub fn progress(&self) -> f32 {
        self.rows_done.load(Ordering::Relaxed) as f32 / self.rows_total.max(1) as f32
    }

    /// `Some(result)` once the thread has finished.
    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
            let h = self.handle.take()?;
            return Some(h.join().unwrap_or_else(|_| Err("export thread panicked".into())));
        }
        None
    }
}

pub fn save_project(doc: &Document, path: &Path) -> Result<(), String> {
    let json = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load_project(path: &Path) -> Result<Document, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where the working document is kept between runs.
pub fn autosave_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("gradient-rs").join("autosave.json"))
}

pub fn autosave(doc: &Document) {
    if let Some(p) = autosave_path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = save_project(doc, &p);
    }
}
