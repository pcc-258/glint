//! A minimal PNG codec, enough to crop a screenshot on the platform that has no
//! Core Graphics.
//!
//! Deliberately narrow: 8-bit RGBA, one IDAT, no interlacing — the two shapes this
//! code either encodes (a captured window) or decodes (that same window, to crop).
//! A general PNG library would be a large dependency for that, and the alternative
//! is re-capturing through a platform API that cannot take a region.

/// Encode raw RGBA rows (each row already prefixed with its filter byte) as a PNG.
pub fn encode(width: u32, height: u32, raw_with_filters: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw_with_filters.len() + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    // IHDR: width, height, bit depth 8, colour type 6 (RGBA), no interlacing.
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // colour type: RGBA
    ihdr.push(0); // compression: deflate
    ihdr.push(0); // filter method
    ihdr.push(0); // interlace: none
    write_chunk(&mut out, b"IHDR", &ihdr);

    // The image data is stored uncompressed: a deflate "stored" block is a valid
    // stream, and this code only ever runs once per capture.
    let mut zlib = Vec::with_capacity(raw_with_filters.len() + 64);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no dict, fastest
    for (index, block) in raw_with_filters.chunks(65_535).enumerate() {
        let last = index == raw_with_filters.len().saturating_sub(1) / 65_535;
        zlib.push(if last { 1 } else { 0 });
        zlib.extend_from_slice(&(block.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (a, b) = adler32(raw_with_filters);
    zlib.extend_from_slice(&a.to_be_bytes());
    zlib.extend_from_slice(&b.to_be_bytes());
    write_chunk(&mut out, b"IDAT", &zlib);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(kind, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(kind: &[u8], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in kind.iter().chain(data) {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Adler-32 over one payload, returned as two halves so both can be written
/// without a 64-bit intermediate that would differ from the zlib definition.
fn adler32(data: &[u8]) -> (u16, u16) {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for byte in data {
        a = (a + *byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    (b as u16, a as u16)
}

/// Decode a PNG this module produced back into RGBA rows, without filter bytes.
pub fn decode_rgba(png: &[u8]) -> Result<(u32, u32, Vec<u8>), crate::protocol::Error> {
    let unsupported = |detail: &str| crate::protocol::Error::operation(format!(
        "PNG could not be decoded: {detail}"
    ));

    if !png.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Err(unsupported("not a PNG"));
    }
    let mut offset = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut data: Option<&[u8]> = None;
    while offset + 8 <= png.len() {
        let length = u32::from_be_bytes([png[offset], png[offset + 1], png[offset + 2], png[offset + 3]]) as usize;
        let kind = &png[offset + 4..offset + 8];
        let body = &png[offset + 8..(offset + 8 + length).min(png.len())];
        match kind {
            b"IHDR" if body.len() >= 13 => {
                width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
                if body[8] != 8 || body[9] != 6 {
                    return Err(unsupported("only 8-bit RGBA is supported"));
                }
            }
            b"IDAT" => data = Some(body),
            b"IEND" => break,
            _ => {}
        }
        offset += 12 + length;
    }
    let Some(data) = data else { return Err(unsupported("no image data")) };

    // Skip the two zlib header bytes and the four checksum bytes, then walk the
    // stored deflate blocks.
    let mut cursor = 2;
    let end = data.len().saturating_sub(4);
    let mut raw = Vec::new();
    while cursor + 5 <= end {
        let header = data[cursor];
        let length = u16::from_le_bytes([data[cursor + 1], data[cursor + 2]]) as usize;
        cursor += 5;
        let available = end.saturating_sub(cursor);
        let take = length.min(available);
        raw.extend_from_slice(&data[cursor..cursor + take]);
        cursor += take;
        if header & 1 == 1 {
            break;
        }
    }

    let stride = width as usize * 4 + 1;
    if raw.len() < stride * height as usize {
        return Err(unsupported("image data is truncated"));
    }
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..height as usize {
        let start = row * stride;
        // Only filter type 0 (none) is produced by this encoder; anything else
        // means the payload came from somewhere this codec does not handle.
        if raw[start] != 0 {
            return Err(unsupported("a filtered row is not supported"));
        }
        pixels.extend_from_slice(&raw[start + 1..start + 1 + width as usize * 4]);
    }
    Ok((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_one_pixel() {
        let raw = vec![0u8, 10, 20, 30, 255];
        let png = encode(1, 1, &raw);
        let (width, height, pixels) = decode_rgba(&png).expect("decode");
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels, vec![10, 20, 30, 255]);
    }

    #[test]
    fn round_trips_a_grid() {
        let width = 3u32;
        let height = 2u32;
        let mut raw = Vec::new();
        for row in 0..height {
            raw.push(0);
            for column in 0..width {
                raw.extend_from_slice(&[row as u8, column as u8, 7, 255]);
            }
        }
        let png = encode(width, height, &raw);
        let (w, h, pixels) = decode_rgba(&png).expect("decode");
        assert_eq!((w, h), (width, height));
        // Row 1, column 2 must be where the encoder put it.
        let offset = ((1 * width + 2) * 4) as usize;
        assert_eq!(&pixels[offset..offset + 4], &[1, 2, 7, 255]);
    }

    #[test]
    fn the_chunk_crc_matches_a_known_value() {
        // The IHDR of a 1x1 image, as a well-known CRC reference.
        assert_eq!(crc32(b"IEND", &[]), 0xAE42_6082);
    }
}
