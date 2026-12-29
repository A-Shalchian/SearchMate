//! Makes a PDF smaller without changing how any page looks.

use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use pdf_extract::{Document, Object, ObjectId, Stream, dictionary};
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::{Read, Write};

const MOST: u64 = 1 << 30;

pub fn shrink(doc: &mut Document) {
    doc.objects.par_iter_mut().for_each(|(_, object)| {
        if let Object::Stream(stream) = object {
            pack(stream);
        }
    });
    share(doc);
    doc.prune_objects();
}

fn number(stream: &Stream, key: &[u8]) -> Option<u32> {
    stream.dict.get(key).ok()?.as_i64().ok()?.try_into().ok()
}

fn deflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = ZlibEncoder::new(Vec::new(), Compression::best());
    out.write_all(data).ok()?;
    out.finish().ok()
}

/// Photos and other data that is packed in its own way stay as they are.
fn pack(stream: &mut Stream) {
    let filters: Vec<Vec<u8>> = stream.filters().unwrap_or_default().iter().map(|f| f.to_vec()).collect();
    let kind = stream.dict.get(b"Type").and_then(|t| t.as_name()).unwrap_or_default();
    if kind == b"XRef" || kind == b"ObjStm" || stream.dict.has(b"Crypt") {
        return;
    }
    let raw = match filters.as_slice() {
        [] => stream.content.clone(),
        [one] if one == b"FlateDecode" => {
            let mut raw = Vec::new();
            let mut from = ZlibDecoder::new(stream.content.as_slice()).take(MOST);
            if from.read_to_end(&mut raw).is_err() || raw.len() as u64 == MOST {
                return;
            }
            raw
        }
        _ => return,
    };
    let before = stream.content.len();
    if let Some(small) = deflate(&raw).filter(|s| s.len() < before) {
        stream.content = small;
        stream.dict.set("Filter", "FlateDecode");
    }
    // Pictures pack better when each pixel is told by how it differs from the ones beside it.
    if !stream.dict.has(b"DecodeParms") && let Some((small, colors, width)) = picture(stream, &raw).filter(|p| p.0.len() < stream.content.len()) {
        stream.content = small;
        stream.dict.set("Filter", "FlateDecode");
        stream.dict.set("DecodeParms", dictionary! { "Predictor" => 15, "Colors" => colors as i64, "BitsPerComponent" => 8, "Columns" => width as i64 });
    }
    let long = stream.content.len() as i64;
    stream.dict.set("Length", long);
}

fn picture(stream: &Stream, raw: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let (width, height) = (number(stream, b"Width")?, number(stream, b"Height")?);
    if number(stream, b"BitsPerComponent")? != 8 || width == 0 || height == 0 {
        return None;
    }
    let colors = raw.len() / (width as usize * height as usize);
    if raw.len() != colors * width as usize * height as usize {
        return None;
    }
    let kind = match colors {
        1 => png::ColorType::Grayscale,
        3 => png::ColorType::Rgb,
        _ => return None,
    };
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(kind);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder.set_filter(png::Filter::Adaptive);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(raw).ok()?;
    writer.finish().ok()?;
    let (mut at, mut out) = (8, Vec::new());
    while let Some(head) = file.get(at..at + 8) {
        let long = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
        if &head[4..] == b"IDAT" {
            out.extend(file.get(at + 8..at + 8 + long)?);
        }
        at += long + 12;
    }
    Some((out, colors as u32, width))
}

/// Keeps one of each when the same font or picture is in the file more than once.
fn share(doc: &mut Document) {
    let mut first: HashMap<(String, blake3::Hash), ObjectId> = HashMap::new();
    let mut same: HashMap<ObjectId, ObjectId> = HashMap::new();
    for (id, object) in &doc.objects {
        if let Object::Stream(stream) = object {
            let key = (format!("{:?}", stream.dict), blake3::hash(&stream.content));
            let kept = *first.entry(key).or_insert(*id);
            if kept != *id {
                same.insert(*id, kept);
            }
        }
    }
    if !same.is_empty() {
        doc.traverse_objects(|object| {
            if let Object::Reference(id) = object && let Some(kept) = same.get(id) {
                *id = *kept;
            }
        });
        same.keys().for_each(|id| drop(doc.objects.remove(id)));
    }
}
