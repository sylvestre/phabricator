//! `updateDimensions()`: the width and height PHP records for an uploaded
//! image, which it measures by decoding it with GD
//! (`imagecreatefromstring()`, then `imagesx()` and `imagesy()`).
//!
//! GD's decoders (libpng 1.6, libjpeg, its own GIF reader) accept and
//! refuse images in ways too many to reproduce, and a decoding which runs
//! out of PHP's `memory_limit` kills the request. So Rust only measures
//! images it can prove GD decodes: PNG files whose every byte up to `IEND`
//! is well formed (signature, `IHDR` first, chunk names and CRCs, only the
//! critical chunks of the standard, the image data one zlib stream which
//! inflates to exactly the rows the header announces, each with a valid
//! filter type; text chunks with a CRC error, which libpng discards, are
//! skipped), and GIF files whose blocks are well formed up to the
//! first image, which is confined to the screen and starts with a pixel
//! (GD's reader keeps its first image, and refuses it without a color),
//! and baseline and progressive JPEG files whose markers libjpeg reads
//! without an error, with a progression it doesn't warn about (its
//! warnings about the compressed data don't stop GD), small enough
//! for PHP's memory. For those, GD's image is the header's
//! size. Anything else is `None`, and the caller leaves the upload to PHP.
//! `tests/oracle/images.php` checks this against PHP's GD.

use flate2::{Crc, Decompress, FlushDecompress, Status};

/// The PNG signature, which `imagecreatefromstring()` looks for.
const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// The most memory GD's decoding may take from PHP's 128 MB
/// `memory_limit`: bundled GD allocates the image there (4 bytes a pixel
/// for truecolor images), libpng and libjpeg their rows elsewhere. On the
/// development stack, a drop upload of a 94 MB image (5600x4200) still
/// gets its dimensions: this leaves room for the request and the data.
const MAX_DECODE_BYTES: u64 = 56 * 1024 * 1024;

/// The largest data measured: PHP holds a few copies of it while it
/// stores the file, on top of the decoding.
const MAX_DATA_BYTES: usize = 4 * 1024 * 1024;

/// The longest chunk other than `IDAT` taken (libpng refuses chunks over
/// its `user_chunk_malloc_max`).
const MAX_CHUNK_BYTES: u32 = 1024 * 1024;

/// The most chunks taken (libpng caches some ancillary chunks, up to
/// `user_chunk_cache_max`).
const MAX_CHUNKS: usize = 500;

/// libpng's default `user_width_max` and `user_height_max`.
const MAX_SIDE: u32 = 1_000_000;

/// The Adam7 passes: first column, first row, column step, row step.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// The width and height GD finds in `data`, when Rust can prove GD decodes
/// it; `None` otherwise (PHP must measure it).
pub fn gd_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() > MAX_DATA_BYTES {
        return None;
    }
    if data.starts_with(SIGNATURE) {
        png_dimensions(data)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        gif_dimensions(data)
    } else if data.starts_with(b"\xff\xd8\xff") {
        jpeg_dimensions(data)
    } else {
        None
    }
}

/// The dimensions of a GIF file as `gdImageCreateFromGifCtx()` reads it:
/// the size of its first image, which Rust takes when it is confined to
/// the logical screen, its color table is there and its LZW data starts with
/// a pixel (a literal code, after clear codes), so GD's palette image has
/// a color.
fn gif_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let mut reader = Reader(data.get(6..)?);
    let screen = reader.take(7)?;
    let screen_width = u16::from_le_bytes([screen[0], screen[1]]);
    let screen_height = u16::from_le_bytes([screen[2], screen[3]]);
    let global_table = screen[4] & 0x80 != 0;
    if global_table {
        reader.take(3 << ((screen[4] & 0x07) + 1))?;
    }
    loop {
        match reader.take(1)?[0] {
            // An extension: its label, then data blocks up to an empty one.
            b'!' => {
                reader.take(1)?;
                while !reader.sub_block()?.is_empty() {}
            }
            b',' => break,
            // GD skips other bytes, and stops at the trailer without an
            // image: Rust takes neither.
            _ => return None,
        }
    }
    let descriptor = reader.take(9)?;
    let field = |index: usize| u16::from_le_bytes([descriptor[index], descriptor[index + 1]]);
    let (left, top, width, height) = (field(0), field(2), field(4), field(6));
    // GD refuses an image which isn't confined to the screen, and makes
    // one of the image's size otherwise, wherever it is.
    if u32::from(left) + u32::from(width) > u32::from(screen_width)
        || u32::from(top) + u32::from(height) > u32::from(screen_height)
        || width == 0
        || height == 0
    {
        return None;
    }
    if descriptor[8] & 0x80 != 0 {
        reader.take(3 << ((descriptor[8] & 0x07) + 1))?;
    } else if !global_table {
        return None;
    }
    if u64::from(width) * u64::from(height) * 4 > MAX_DECODE_BYTES {
        return None;
    }
    let minimum = reader.take(1)?[0];
    if !(2..=8).contains(&minimum) {
        return None;
    }
    // The first codes, of `minimum + 1` bits, least significant bit first:
    // GD skips clear codes and draws the first other code.
    let block = reader.sub_block().filter(|block| block.len() >= 2)?;
    let size = u32::from(minimum) + 1;
    let clear = 1u32 << minimum;
    let mut bits: u64 = block
        .iter()
        .take(7)
        .rev()
        .fold(0, |acc, &byte| (acc << 8) | u64::from(byte));
    let mut available = 8 * u32::try_from(block.len().min(7)).ok()?;
    while available >= size {
        let code = u32::try_from(bits & ((1 << size) - 1)).ok()?;
        bits >>= size;
        available -= size;
        if code != clear {
            return (code < clear).then_some((u32::from(width), u32::from(height)));
        }
    }
    None
}

/// The dimensions of a JPEG file as `gdImageCreateFromJpegCtx()` reads it
/// with libjpeg: Rust takes baseline and extended sequential Huffman files
/// (`SOF0`, `SOF1`) of 8-bit samples with one or three components, whose
/// segments are only application data, comments, quantization, Huffman
/// and restart interval tables, each well formed as libjpeg checks it,
/// then one scan of every component with defined tables, ending with
/// `EOI` (restart markers inside). libjpeg only warns about the scan's
/// data, which GD ignores (`gd.jpeg_ignore_warning`).
fn jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let mut rest = &data[2..];
    let mut quantization = [false; 4];
    // DC and AC Huffman tables.
    let mut huffman = [[false; 4]; 2];
    let mut frame: Option<Frame> = None;
    loop {
        let [0xff, marker, high, low, ..] = *rest else {
            return None;
        };
        let length = usize::from(u16::from_be_bytes([high, low]));
        if length < 2 || rest.len() < 2 + length {
            return None;
        }
        let body = &rest[4..2 + length];
        rest = &rest[2 + length..];
        match marker {
            // APPn and COM: skipped (JFIF and Adobe's are only read).
            0xe0..=0xef | 0xfe => {}
            0xdb => check_quantization(body, &mut quantization)?,
            0xc4 => check_huffman(body, &mut huffman)?,
            0xdd => {
                if body.len() != 2 {
                    return None;
                }
            }
            0xc0 | 0xc1 => {
                if frame.is_some() {
                    return None;
                }
                frame = Some(parse_frame(body)?);
            }
            0xc2 => {
                if frame.is_some() {
                    return None;
                }
                let frame = parse_frame(body)?;
                return progressive_dimensions(&frame, rest, quantization, huffman);
            }
            0xda => {
                let Frame {
                    width,
                    height,
                    components,
                } = frame?;
                check_scan(body, &components, quantization, huffman)?;
                if u64::from(width) * u64::from(height) * 4 > MAX_DECODE_BYTES {
                    return None;
                }
                return check_entropy_data(rest).then_some((u32::from(width), u32::from(height)));
            }
            _ => return None,
        }
    }
}

/// A JPEG frame: its size and its components' identifiers, blocks a unit
/// and quantization tables.
struct Frame {
    width: u16,
    height: u16,
    components: Vec<(u8, u8, u8)>,
}

/// `get_dqt()`: tables of 8 or 16-bit values, indexes up to 3.
fn check_quantization(mut body: &[u8], defined: &mut [bool; 4]) -> Option<()> {
    while let Some((&first, rest)) = body.split_first() {
        let (precision, index) = (first >> 4, usize::from(first & 0x0f));
        let size = match precision {
            0 => 64,
            1 => 128,
            _ => return None,
        };
        if index > 3 || rest.len() < size {
            return None;
        }
        defined[index] = true;
        body = &rest[size..];
    }
    Some(())
}

/// `get_dht()` and `jpeg_make_d_derived_tbl()`: each table's code lengths
/// must make a prefix code, with DC symbols up to 15.
fn check_huffman(mut body: &[u8], defined: &mut [[bool; 4]; 2]) -> Option<()> {
    while !body.is_empty() {
        if body.len() < 17 {
            return None;
        }
        let (class, index) = (usize::from(body[0] >> 4), usize::from(body[0] & 0x0f));
        if class > 1 || index > 3 {
            return None;
        }
        let counts = &body[1..17];
        let total: usize = counts.iter().map(|&count| usize::from(count)).sum();
        if total > 256 || body.len() < 17 + total {
            return None;
        }
        let symbols = &body[17..17 + total];
        if class == 0 && symbols.iter().any(|&symbol| symbol > 15) {
            return None;
        }
        // The canonical codes, of which libjpeg refuses the all-ones one of
        // each length.
        let mut code: u32 = 0;
        for (bits, &count) in (1u32..).zip(counts) {
            code += u32::from(count);
            if code >= 1 << bits {
                return None;
            }
            code <<= 1;
        }
        defined[class][index] = true;
        body = &body[17 + total..];
    }
    Some(())
}

/// `get_sof()` and `initial_setup()`: the size, and the components'
/// identifiers, sampling factors and quantization tables.
fn parse_frame(body: &[u8]) -> Option<Frame> {
    let [precision, h0, h1, w0, w1, count, ref components @ ..] = *body else {
        return None;
    };
    let height = u16::from_be_bytes([h0, h1]);
    let width = u16::from_be_bytes([w0, w1]);
    if precision != 8
        || !(1..=65500).contains(&width)
        || !(1..=65500).contains(&height)
        || !matches!(count, 1 | 3)
        || components.len() != 3 * usize::from(count)
    {
        return None;
    }
    let mut parsed = Vec::new();
    for component in components.chunks(3) {
        let (id, horizontal, vertical, table) = (
            component[0],
            component[1] >> 4,
            component[1] & 0x0f,
            component[2],
        );
        if !(1..=4).contains(&horizontal)
            || !(1..=4).contains(&vertical)
            || table > 3
            || parsed.iter().any(|&(other, _, _)| other == id)
        {
            return None;
        }
        parsed.push((id, horizontal * vertical, table));
    }
    Some(Frame {
        width,
        height,
        components: parsed,
    })
}

/// `get_sos()`: one scan of every component in the frame's order, with
/// defined tables, the sequential spectral selection, and at most 10
/// blocks a unit (`D_MAX_BLOCKS_IN_MCU`).
fn check_scan(
    body: &[u8],
    components: &[(u8, u8, u8)],
    quantization: [bool; 4],
    huffman: [[bool; 4]; 2],
) -> Option<()> {
    let (&count, rest) = body.split_first()?;
    if usize::from(count) != components.len() || rest.len() != 2 * components.len() + 3 {
        return None;
    }
    let mut blocks = 0;
    for (selector, &(id, sampling, table)) in rest.chunks(2).zip(components) {
        let (dc, ac) = (
            usize::from(selector[1] >> 4),
            usize::from(selector[1] & 0x0f),
        );
        if selector[0] != id
            || dc > 3
            || ac > 3
            || !huffman[0][dc]
            || !huffman[1][ac]
            || !quantization[usize::from(table)]
        {
            return None;
        }
        blocks += u32::from(if components.len() == 1 { 1 } else { sampling });
    }
    let spectral = &rest[2 * components.len()..];
    (blocks <= 10 && spectral == [0, 63, 0]).then_some(())
}

/// The dimensions of a progressive JPEG file (`SOF2`) whose segments after
/// the frame are scans, tables and application data up to `EOI`: each
/// scan as `get_sos()` and `start_pass_phuff_decoder()` check it (its
/// components in the frame's order, defined tables, a valid spectral
/// selection and successive approximation), without the progression
/// libjpeg warns about (a coefficient refined before its first scan,
/// AC before DC), every component's DC coefficients sent; its entropy
/// data only stuffed bytes and restart markers. libjpeg keeps every
/// coefficient (2 bytes each) until the end, on top of GD's image.
fn progressive_dimensions(
    frame: &Frame,
    mut rest: &[u8],
    mut quantization: [bool; 4],
    mut huffman: [[bool; 4]; 2],
) -> Option<(u32, u32)> {
    let pixels = u64::from(frame.width) * u64::from(frame.height);
    let components = frame.components.len();
    if pixels * (4 + 2 * components as u64) > MAX_DECODE_BYTES {
        return None;
    }
    // The last successive approximation bit of each coefficient, or none.
    let mut bits = vec![[-1i32; 64]; components];
    loop {
        let [0xff, marker, ..] = *rest else {
            return None;
        };
        if marker == 0xd9 {
            return bits
                .iter()
                .all(|coefficients| coefficients[0] >= 0)
                .then_some((u32::from(frame.width), u32::from(frame.height)));
        }
        let [_, _, high, low, ..] = *rest else {
            return None;
        };
        let length = usize::from(u16::from_be_bytes([high, low]));
        if length < 2 || rest.len() < 2 + length {
            return None;
        }
        let body = &rest[4..2 + length];
        rest = &rest[2 + length..];
        match marker {
            0xe0..=0xef | 0xfe => {}
            0xdb => check_quantization(body, &mut quantization)?,
            0xc4 => check_huffman(body, &mut huffman)?,
            0xdd => {
                if body.len() != 2 {
                    return None;
                }
            }
            0xda => {
                check_progressive_scan(
                    body,
                    &frame.components,
                    (quantization, huffman),
                    &mut bits,
                )?;
                rest = skip_entropy_data(rest)?;
            }
            _ => return None,
        }
    }
}

/// `get_sos()` and `start_pass_phuff_decoder()` of a progressive scan, with
/// the progression it records in `bits` (per component of the frame).
fn check_progressive_scan(
    body: &[u8],
    components: &[(u8, u8, u8)],
    (quantization, huffman): ([bool; 4], [[bool; 4]; 2]),
    bits: &mut [[i32; 64]],
) -> Option<()> {
    let (&count, rest) = body.split_first()?;
    let count = usize::from(count);
    if !(1..=4).contains(&count) || rest.len() != 2 * count + 3 {
        return None;
    }
    let (selectors, spectral) = rest.split_at(2 * count);
    let (start, end, high, low) = (
        usize::from(spectral[0]),
        usize::from(spectral[1]),
        i32::from(spectral[2] >> 4),
        i32::from(spectral[2] & 0x0f),
    );
    let dc = start == 0;
    if (dc && end != 0) || (!dc && (start > end || end > 63 || count != 1)) {
        return None;
    }
    if (high != 0 && low != high - 1) || low > 13 {
        return None;
    }
    let mut previous = None;
    let mut blocks = 0;
    for selector in selectors.chunks(2) {
        let index = components.iter().position(|(id, ..)| *id == selector[0])?;
        // In the frame's order, each once.
        if previous.is_some_and(|previous| index <= previous) {
            return None;
        }
        previous = Some(index);
        let (_, sampling, table) = components[index];
        let (dc_table, ac_table) = (
            usize::from(selector[1] >> 4),
            usize::from(selector[1] & 0x0f),
        );
        if dc_table > 3 || ac_table > 3 || !quantization[usize::from(table)] {
            return None;
        }
        // DC first scans decode with a DC table, AC scans with an AC one.
        if (dc && high == 0 && !huffman[0][dc_table]) || (!dc && !huffman[1][ac_table]) {
            return None;
        }
        blocks += u32::from(if count == 1 { 1 } else { sampling });
        let coefficients = &mut bits[index];
        if !dc && coefficients[0] < 0 {
            return None;
        }
        for coefficient in &mut coefficients[start..=end] {
            if high != (*coefficient).max(0) || (high == 0 && *coefficient >= 0) {
                return None;
            }
            *coefficient = low;
        }
    }
    (blocks <= 10).then_some(())
}

/// The data after a scan's compressed data, which may hold only stuffed
/// bytes and restart markers: from the next other marker.
fn skip_entropy_data(data: &[u8]) -> Option<&[u8]> {
    let mut index = 0;
    while index + 1 < data.len() {
        if data[index] == 0xff {
            match data[index + 1] {
                0x00 | 0xd0..=0xd7 => index += 2,
                _ => return Some(&data[index..]),
            }
        } else {
            index += 1;
        }
    }
    None
}

/// Whether the compressed data runs to `EOI`, with only stuffed bytes and
/// restart markers inside.
fn check_entropy_data(data: &[u8]) -> bool {
    let mut index = 0;
    while index + 1 < data.len() {
        if data[index] == 0xff {
            match data[index + 1] {
                0x00 | 0xd0..=0xd7 => index += 2,
                0xd9 => return true,
                _ => return false,
            }
        } else {
            index += 1;
        }
    }
    false
}

/// Reads a GIF file's bytes in order.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// The next `count` bytes.
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        if self.0.len() < count {
            return None;
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(taken)
    }

    /// The next data sub-block, empty for the terminating one.
    fn sub_block(&mut self) -> Option<&'a [u8]> {
        let length = self.take(1)?[0];
        self.take(usize::from(length))
    }
}

/// The header of a PNG file.
#[derive(Debug, Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    color: u8,
    interlaced: bool,
}

impl Header {
    /// `IHDR`'s data, if libpng takes it.
    fn parse(data: &[u8]) -> Option<Self> {
        let [
            w0,
            w1,
            w2,
            w3,
            h0,
            h1,
            h2,
            h3,
            depth,
            color,
            compression,
            filter,
            interlace,
        ] = *data
        else {
            return None;
        };
        let width = u32::from_be_bytes([w0, w1, w2, w3]);
        let height = u32::from_be_bytes([h0, h1, h2, h3]);
        let depths: &[u8] = match color {
            0 => &[1, 2, 4, 8, 16],
            2 | 4 | 6 => &[8, 16],
            3 => &[1, 2, 4, 8],
            _ => return None,
        };
        let valid = (1..=MAX_SIDE).contains(&width)
            && (1..=MAX_SIDE).contains(&height)
            && depths.contains(&depth)
            && compression == 0
            && filter == 0
            && interlace <= 1;
        valid.then_some(Self {
            width,
            height,
            depth,
            color,
            interlaced: interlace == 1,
        })
    }

    /// Bits per pixel.
    fn bits_per_pixel(self) -> u64 {
        let channels = match self.color {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        };
        channels * u64::from(self.depth)
    }

    /// The length of each filtered row of the image data, with its filter
    /// byte, in order (the passes' rows for interlaced images).
    fn rows(self) -> Vec<(u64, u32)> {
        let row = |width: u32| 1 + (u64::from(width) * self.bits_per_pixel()).div_ceil(8);
        if !self.interlaced {
            return vec![(row(self.width), self.height)];
        }
        ADAM7
            .iter()
            .filter_map(|&(x0, y0, dx, dy)| {
                let width = self.width.saturating_sub(x0).div_ceil(dx);
                let height = self.height.saturating_sub(y0).div_ceil(dy);
                (width > 0 && height > 0).then(|| (row(width), height))
            })
            .collect()
    }

    /// What GD's decoding allocates from PHP's memory: a truecolor image at
    /// most, and its row pointers.
    fn decode_bytes(self) -> u64 {
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        width * height * 4 + height * 8
    }
}

/// The dimensions of a PNG file every byte of which up to `IEND` is well
/// formed.
fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let mut rest = &data[SIGNATURE.len()..];
    let mut header = None;
    let mut palette = false;
    let mut image_data = Vec::new();
    // 0: before IDAT, 1: in the IDAT chunks, 2: after them.
    let mut idat_state = 0;
    let mut chunks = 0;
    loop {
        chunks += 1;
        if chunks > MAX_CHUNKS || rest.len() < 12 {
            return None;
        }
        let length = u32::from_be_bytes(rest[..4].try_into().ok()?);
        let name: [u8; 4] = rest[4..8].try_into().ok()?;
        let length_usize = usize::try_from(length).ok()?;
        if length > 0x7fff_ffff || rest.len() < 12 + length_usize {
            return None;
        }
        let body = &rest[8..8 + length_usize];
        let crc = u32::from_be_bytes(rest[8 + length_usize..12 + length_usize].try_into().ok()?);
        rest = &rest[12 + length_usize..];
        if !name.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        let mut computed = Crc::new();
        computed.update(&name);
        computed.update(body);
        if computed.sum() != crc {
            // libpng warns about an ancillary chunk's CRC error and
            // discards it (`PNG_CRC_DEFAULT`); Rust takes text chunks
            // after the header, whose handler checks nothing before.
            if &name != b"tEXt" || header.is_none() || length > MAX_CHUNK_BYTES {
                return None;
            }
            if idat_state == 1 {
                idat_state = 2;
            }
            continue;
        }
        if &name != b"IDAT" && length > MAX_CHUNK_BYTES {
            return None;
        }
        if header.is_none() {
            if &name != b"IHDR" {
                return None;
            }
            header = Some(Header::parse(body)?);
            continue;
        }
        let parsed = header?;
        if &name == b"IDAT" {
            if idat_state == 2 || (parsed.color == 3 && !palette) {
                return None;
            }
            idat_state = 1;
            image_data.extend_from_slice(body);
            continue;
        }
        if idat_state == 1 {
            idat_state = 2;
        }
        match &name {
            b"IEND" => {
                if idat_state != 2 || length != 0 {
                    return None;
                }
                break;
            }
            b"PLTE" => {
                // libpng refuses duplicates and palettes after the image
                // data; it ignores those of grayscale images, which Rust
                // doesn't take.
                let entries = length / 3;
                let max = if parsed.color == 3 {
                    1 << parsed.depth
                } else {
                    256
                };
                if palette
                    || idat_state != 0
                    || matches!(parsed.color, 0 | 4)
                    || length % 3 != 0
                    || entries == 0
                    || entries > max
                {
                    return None;
                }
                palette = true;
            }
            // Other critical chunks: libpng refuses those it doesn't know,
            // and a second header.
            _ if name[0].is_ascii_uppercase() => return None,
            // Ancillary chunks: libpng skips those it doesn't know, and only
            // warns about the others' errors.
            _ => {}
        }
    }
    let header = header?;
    if header.decode_bytes() > MAX_DECODE_BYTES {
        return None;
    }
    // GD's `overflow2()` checks, on 32-bit ints.
    if u64::from(header.width) * u64::from(header.height) * 4 > i32::MAX as u64 {
        return None;
    }
    check_image_data(&image_data, &header.rows())?;
    Some((header.width, header.height))
}

/// Checks that `compressed` is one zlib stream, with nothing after it,
/// which inflates to exactly the `rows` (length, count), each starting
/// with a filter type libpng knows.
fn check_image_data(compressed: &[u8], rows: &[(u64, u32)]) -> Option<()> {
    let expected: u64 = rows
        .iter()
        .map(|&(length, count)| length * u64::from(count))
        .sum();
    // libpng rejects image data chunks longer than the image and zlib's
    // overhead could need (`png_check_chunk_length()`); this is its
    // smallest limit, for all the chunks together.
    if u64::try_from(compressed.len()).ok()? > expected + 6 + 5 * (expected / 32566 + 1) {
        return None;
    }
    let mut filter_offsets = rows
        .iter()
        .flat_map(|&(length, count)| std::iter::repeat_n(length, count as usize))
        .scan(0u64, |offset, length| {
            let start = *offset;
            *offset += length;
            Some(start)
        })
        .peekable();
    let mut inflater = Decompress::new(true);
    let mut buffer = vec![0u8; 64 * 1024];
    let mut produced: u64 = 0;
    loop {
        let consumed = usize::try_from(inflater.total_in()).ok()?;
        let before = inflater.total_out();
        let status = inflater
            .decompress(&compressed[consumed..], &mut buffer, FlushDecompress::None)
            .ok()?;
        let written = usize::try_from(inflater.total_out() - before).ok()?;
        for (index, &byte) in buffer[..written].iter().enumerate() {
            let offset = produced + index as u64;
            if filter_offsets.peek() == Some(&offset) {
                filter_offsets.next();
                if byte > 4 {
                    return None;
                }
            }
        }
        produced += written as u64;
        if produced > expected {
            return None;
        }
        match status {
            Status::StreamEnd => break,
            Status::Ok => {}
            Status::BufError => return None,
        }
        if written == 0 && usize::try_from(inflater.total_in()).ok()? == consumed {
            return None;
        }
    }
    let all_read = inflater.total_in() == u64::try_from(compressed.len()).ok()?;
    (all_read && produced == expected && filter_offsets.next().is_none()).then_some(())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::write::ZlibEncoder;

    use super::*;

    fn chunk(name: [u8; 4], body: &[u8]) -> Vec<u8> {
        let mut crc = Crc::new();
        crc.update(&name);
        crc.update(body);
        let mut out = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        out.extend_from_slice(&name);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc.sum().to_be_bytes());
        out
    }

    fn png(width: u32, height: u32, color: u8, rows: &[u8]) -> Vec<u8> {
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, color, 0, 0, 0]);
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(rows).unwrap();
        let mut out = SIGNATURE.to_vec();
        out.extend(chunk(*b"IHDR", &ihdr));
        out.extend(chunk(*b"IDAT", &encoder.finish().unwrap()));
        out.extend(chunk(*b"IEND", b""));
        out
    }

    #[test]
    fn measures_well_formed_files() {
        let rows = [0, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12];
        assert_eq!(gd_dimensions(&png(2, 2, 2, &rows)), Some((2, 2)));
    }

    #[test]
    fn leaves_the_rest_to_php() {
        // A bad filter type.
        let rows = [5, 1, 2, 3, 4, 5, 6, 0, 7, 8, 9, 10, 11, 12];
        assert_eq!(gd_dimensions(&png(2, 2, 2, &rows)), None);
        // Too little data.
        assert_eq!(gd_dimensions(&png(2, 2, 2, &rows[..10])), None);
        // A palette image without a palette.
        assert_eq!(gd_dimensions(&png(2, 1, 3, &[0, 0, 0])), None);
        // Truncated before IEND.
        let full = png(1, 1, 0, &[0, 0]);
        assert_eq!(gd_dimensions(&full[..full.len() - 12]), None);
        // Not a PNG.
        assert_eq!(gd_dimensions(b"GIF89a......"), None);
    }
}
