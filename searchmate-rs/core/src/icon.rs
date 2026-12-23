pub const PNG: &[u8] = include_bytes!("../../assets/icon.png");

pub struct Rgba {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn rgba() -> Rgba {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(PNG));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().expect("bundled icon.png is valid");
    let mut pixels = vec![0; reader.output_buffer_size().expect("icon size fits in memory")];
    let info = reader.next_frame(&mut pixels).expect("bundled icon.png decodes");
    pixels.truncate(info.buffer_size());
    Rgba { pixels, width: info.width, height: info.height }
}
