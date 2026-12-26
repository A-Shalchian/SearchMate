use rayon::prelude::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const TOO_SMALL: u64 = 256 << 10;
const MAX_CHILDREN: usize = 60;

#[derive(Default, Debug, Clone)]
pub struct Node {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub children: Vec<Node>,
}

/// Small files are counted in their folder's size but not kept, which keeps a whole drive in a few MB.
pub fn scan(dir: &Path, name: String, cancel: &AtomicBool, seen: &AtomicU64) -> Node {
    let mut node = Node { name, is_dir: true, ..Node::default() };
    let Ok(entries) = std::fs::read_dir(crate::fileops::real(dir)) else { return node };
    if cancel.load(Relaxed) {
        return node;
    }
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() {
            folders.push(name);
        } else if !meta.is_symlink() {
            node.size += meta.len();
            seen.fetch_add(meta.len(), Relaxed);
            if meta.len() >= TOO_SMALL {
                node.children.push(Node { name, size: meta.len(), is_dir: false, children: Vec::new() });
            }
        }
    }
    let inner: Vec<Node> = folders.into_par_iter().map(|name| scan(&dir.join(&name), name, cancel, seen)).collect();
    node.size += inner.iter().map(|n| n.size).sum::<u64>();
    node.children.extend(inner.into_iter().filter(|n| n.size >= TOO_SMALL));
    node.children.sort_by(|a, b| b.size.cmp(&a.size));
    node.children.truncate(MAX_CHILDREN);
    node.children.shrink_to_fit();
    node
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Places blocks whose areas match `sizes` (largest first), keeping each close to a square.
pub fn layout(sizes: &[u64], total: u64, area: Block) -> Vec<Block> {
    let scale = area.w as f64 * area.h as f64 / total.max(1) as f64;
    let areas: Vec<f64> = sizes.iter().map(|&s| s as f64 * scale).collect();
    let (mut x, mut y, mut w, mut h) = (area.x as f64, area.y as f64, area.w as f64, area.h as f64);
    let mut out = Vec::with_capacity(sizes.len());
    let mut at = 0;
    while at < areas.len() && w > 0.0 && h > 0.0 {
        let side = w.min(h);
        let worst = |sum: f64, biggest: f64, smallest: f64| (side * side * biggest / (sum * sum)).max(sum * sum / (side * side * smallest));
        let mut sum = areas[at];
        let mut end = at + 1;
        while end < areas.len() && worst(sum + areas[end], areas[at], areas[end]) <= worst(sum, areas[at], areas[end - 1]) {
            sum += areas[end];
            end += 1;
        }
        let depth = sum / side;
        let mut along = 0.0;
        for area in &areas[at..end] {
            let length = area / depth;
            let (bx, by, bw, bh) = if w >= h { (x, y + along, depth, length) } else { (x + along, y, length, depth) };
            out.push(Block { x: bx as f32, y: by as f32, w: bw as f32, h: bh as f32 });
            along += length;
        }
        if w >= h {
            x += depth;
            w -= depth;
        } else {
            y += depth;
            h -= depth;
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_fill_the_area_without_overlap() {
        let sizes = [600, 600, 400, 300, 200, 200, 100];
        let area = Block { x: 0.0, y: 0.0, w: 600.0, h: 400.0 };
        let blocks = layout(&sizes, sizes.iter().sum(), area);
        assert_eq!(blocks.len(), sizes.len());
        for (b, s) in blocks.iter().zip(sizes) {
            assert!((b.w * b.h - s as f32 * 100.0).abs() < 1.0);
            assert!(b.x >= -0.1 && b.y >= -0.1 && b.x + b.w <= 600.1 && b.y + b.h <= 400.1);
            assert!(b.w / b.h < 4.0 && b.h / b.w < 4.0);
        }
        assert_eq!(layout(&[50], 100, area)[0].w, 300.0);
        assert!(layout(&[], 0, area).is_empty());
    }
}
