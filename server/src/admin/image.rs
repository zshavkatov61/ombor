//! Проверка загруженных картинок вместо Pillow (forms.ImageField и validate_image_file_extension).
//!
//! Формат узнаётся по содержимому, а заголовок разбирается так же строго, как Image.open с
//! verify(): двух байт «BM» мало, нужен целый заголовок с размерами. Тип содержимого для
//! хранилища берётся из формата (Image.MIME), а не от браузера и не из имени файла: иначе HTML
//! с подходящими первыми байтами лёг бы в S3 как text/html. ICO и редкие форматы Pillow
//! (PCX, TGA, PPM и др.) не принимаются: для них нужен декодер, а для фото они не нужны.

/// Распознанный формат картинки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Tiff,
}

impl Format {
    /// Image.MIME[format]: этот тип и уходит в хранилище.
    pub fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
            Format::Gif => "image/gif",
            Format::WebP => "image/webp",
            Format::Bmp => "image/bmp",
            Format::Tiff => "image/tiff",
        }
    }
}

/// Расширения, которые пропускает validate_image_file_extension: Image.EXTENSION из Pillow 12.3
/// (get_available_image_extensions), в том же порядке, что и в тексте ошибки Django.
pub const EXTENSIONS: &[&str] = &[
    "avif", "avifs", "blp", "bmp", "dib", "bufr", "cur", "pcx", "dcx", "dds", "ps", "eps", "fit", "fits", "fli", "flc", "ftc",
    "ftu", "gbr", "gif", "grib", "h5", "hdf", "png", "apng", "jp2", "j2k", "jpc", "jpf", "jpx", "j2c", "icns", "ico", "im",
    "iim", "jfif", "jpe", "jpg", "jpeg", "mpg", "mpeg", "tif", "tiff", "mpo", "msp", "palm", "pcd", "pdf", "pxr", "pbm", "pgm",
    "ppm", "pnm", "pfm", "psd", "qoi", "bw", "rgb", "rgba", "sgi", "ras", "tga", "icb", "vda", "vst", "webp", "wmf", "emf",
    "xbm", "xpm",
];

/// Ошибка validate_image_file_extension (FileExtensionValidator) или None, если расширение
/// подходит. Расширение как Path(name).suffix[1:].lower().
pub fn extension_error(file_name: &str) -> Option<String> {
    let extension = match file_name.rfind('.') {
        Some(at) if at > 0 && at + 1 < file_name.len() => file_name[at + 1..].to_lowercase(),
        _ => String::new(),
    };
    if EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    Some(format!("Расширение файлов “{extension}” не поддерживается. Разрешенные расширения: {}.", EXTENSIONS.join(", ")))
}

/// Image.MAX_IMAGE_PIXELS * 2: картинку больше Pillow считает бомбой распаковки и отказывает.
const MAX_PIXELS: u64 = 2 * 89_478_485;

/// Формат картинки, если содержимое разбирается как в Pillow и размеры есть и разумны.
pub fn detect(data: &[u8]) -> Option<Format> {
    let (format, (width, height)) = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        (Format::Png, png(data)?)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        (Format::Jpeg, jpeg(data)?)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        (Format::Gif, gif(data)?)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        (Format::WebP, webp(data)?)
    } else if data.starts_with(b"BM") {
        (Format::Bmp, bmp(data)?)
    } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        (Format::Tiff, tiff(data)?)
    } else {
        return None;
    };
    (width > 0 && height > 0 && width.saturating_mul(height) <= MAX_PIXELS).then_some(format)
}

fn be16(data: &[u8], at: usize) -> Option<u64> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?).into())
}

fn be32(data: &[u8], at: usize) -> Option<u64> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?).into())
}

fn le16(data: &[u8], at: usize) -> Option<u64> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?).into())
}

fn le32(data: &[u8], at: usize) -> Option<u64> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?).into())
}

/// Таблица CRC-32 (как zlib.crc32), считается при сборке.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for part in parts {
        for &byte in *part {
            c = CRC_TABLE[((c ^ u32::from(byte)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

/// PNG: verify() проверяет контрольные суммы всех кусков до IEND; размер и вид пикселей из IHDR,
/// данные (IDAT) обязательны.
fn png(data: &[u8]) -> Option<(u64, u64)> {
    // (глубина цвета, тип цвета), которые знает Pillow (_MODES).
    const MODES: &[(u8, u8)] = &[
        (1, 0),
        (2, 0),
        (4, 0),
        (8, 0),
        (16, 0),
        (8, 2),
        (16, 2),
        (1, 3),
        (2, 3),
        (4, 3),
        (8, 3),
        (8, 4),
        (16, 4),
        (8, 6),
        (16, 6),
    ];
    let mut at = 8;
    let mut size = None;
    let mut has_data = false;
    loop {
        let length = be32(data, at)? as usize;
        let kind = data.get(at + 4..at + 8)?;
        if !kind.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_') {
            return None;
        }
        if kind == b"IEND" {
            break;
        }
        let body = data.get(at + 8..at + 8 + length)?;
        if be32(data, at + 8 + length)? != u64::from(crc32(&[kind, body])) {
            return None;
        }
        match kind {
            b"IHDR" => {
                if body.len() < 13 || body[11] != 0 || !MODES.contains(&(body[8], body[9])) {
                    return None;
                }
                size = Some((be32(body, 0)?, be32(body, 4)?));
            }
            b"IDAT" => has_data = true,
            _ => {}
        }
        at += 12 + length;
    }
    if has_data { size } else { None }
}

/// JPEG: маркеры до начала скана (SOS), как JpegImageFile._open; размер из SOF, 8 бит,
/// 1, 3 или 4 канала. Сами сжатые данные Pillow при проверке не читает.
fn jpeg(data: &[u8]) -> Option<(u64, u64)> {
    let mut at = 2;
    let mut size = None;
    loop {
        // Мусор до 0xFF Pillow пропускает.
        if *data.get(at)? != 0xFF {
            at += 1;
            continue;
        }
        let marker = *data.get(at + 1)?;
        at += 2;
        match marker {
            // FF FF: заполнитель, второй FF начинает следующий маркер.
            0xFF => at -= 1,
            // FF 00 и маркеры без длины (RSTn, SOI, EOI, JPG, JPGn).
            0x00 | 0xC8 | 0xD0..=0xD9 | 0xF0..=0xFD => {}
            0xC0..=0xFE => {
                let length = be16(data, at)? as usize;
                let body = data.get(at + 2..at + length.max(2))?;
                at += length.max(2);
                let frame = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDE);
                if frame {
                    if body.len() < 6 || body[0] != 8 || !matches!(body[5], 1 | 3 | 4) {
                        return None;
                    }
                    size = Some((be16(body, 3)?, be16(body, 1)?));
                }
                if marker == 0xDA {
                    return size;
                }
            }
            _ => return None,
        }
    }
}

/// GIF: логический экран, палитра и блоки до описания первого кадра (GifImageFile._seek(0)).
fn gif(data: &[u8]) -> Option<(u64, u64)> {
    let (mut width, mut height) = (le16(data, 6)?, le16(data, 8)?);
    let flags = *data.get(10)?;
    let mut at = 13;
    if flags & 0x80 != 0 {
        at += 3 << ((flags & 7) + 1);
    }
    loop {
        let block = *data.get(at)?;
        at += 1;
        match block {
            b'!' => {
                let label = *data.get(at)?;
                at += 1;
                let mut first = true;
                loop {
                    let length = *data.get(at)? as usize;
                    let sub = data.get(at + 1..at + 1 + length)?;
                    // Управление кадром: Pillow читает задержку и прозрачность из первого
                    // непустого блока, короткий блок для него ошибка.
                    if first && label == 0xF9 && length > 0 && (length < 3 || (sub[0] & 1 != 0 && length < 4)) {
                        return None;
                    }
                    first = false;
                    at += 1 + length;
                    if length == 0 {
                        break;
                    }
                }
            }
            b',' => {
                let (x, y, w, h) = (le16(data, at)?, le16(data, at + 2)?, le16(data, at + 4)?, le16(data, at + 6)?);
                let local = *data.get(at + 8)?;
                at += 9;
                if local & 0x80 != 0 {
                    at += 3 << ((local & 7) + 1);
                }
                // Байт размера кода LZW: дальше Pillow при проверке не читает.
                data.get(at)?;
                width = width.max(x + w);
                height = height.max(y + h);
                return Some((width, height));
            }
            // Конец файла раньше первого кадра.
            b';' => return None,
            _ => {}
        }
    }
}

/// Размеры из заголовка кадра VP8 (с ключевым кадром) или VP8L, как WebPGetFeatures.
fn webp_frame(kind: &[u8], body: &[u8]) -> Option<(u64, u64)> {
    match kind {
        b"VP8 " => {
            let tag = u32::from(*body.first()?) | u32::from(*body.get(1)?) << 8 | u32::from(*body.get(2)?) << 16;
            let key_frame = tag & 1 == 0;
            let visible = (tag >> 4) & 1 == 1;
            if !key_frame || (tag >> 1) & 7 > 3 || !visible || (tag >> 5) as usize >= body.len() {
                return None;
            }
            if body.get(3..6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            Some((le16(body, 6)? & 0x3FFF, le16(body, 8)? & 0x3FFF))
        }
        b"VP8L" => {
            if *body.first()? != 0x2F || body.get(4)? >> 5 != 0 {
                return None;
            }
            let bits = le32(body, 1)?;
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        _ => None,
    }
}

/// WebP: libwebp разбирает файл целиком, поэтому RIFF не должен быть обрезан; первый кусок
/// VP8, VP8L или VP8X (тогда холст из VP8X и хотя бы один кадр).
fn webp(data: &[u8]) -> Option<(u64, u64)> {
    let end = 8 + le32(data, 4)? as usize;
    let data = data.get(..end)?;
    let mut chunks = Vec::new();
    let mut at = 12;
    while at < end {
        let kind = data.get(at..at + 4)?;
        let length = le32(data, at + 4)? as usize;
        let body = data.get(at + 8..at + 8 + length)?;
        // Кусок нечётной длины дополняется байтом, и он тоже должен быть в файле.
        data.get(..at + 8 + length + (length & 1))?;
        chunks.push((kind, body));
        at += 8 + length + (length & 1);
    }
    let (kind, body) = *chunks.first()?;
    if kind != b"VP8X" {
        return webp_frame(kind, body);
    }
    if body.len() < 10 {
        return None;
    }
    let canvas = (u64::from(body[4]) | u64::from(body[5]) << 8 | u64::from(body[6]) << 16) + 1;
    let canvas = (canvas, (u64::from(body[7]) | u64::from(body[8]) << 8 | u64::from(body[9]) << 16) + 1);
    let has_frame = chunks[1..].iter().any(|(kind, body)| match *kind {
        b"VP8 " | b"VP8L" => webp_frame(kind, body).is_some(),
        // Кадр анимации: 16 байт описания, затем куски кадра (ALPH, VP8 или VP8L).
        b"ANMF" => {
            let mut at = 16;
            let mut found = false;
            while let (Some(kind), Some(length)) = (body.get(at..at + 4), le32(body, at + 4)) {
                let Some(inner) = body.get(at + 8..at + 8 + length as usize) else { break };
                if webp_frame(kind, inner).is_some() {
                    found = true;
                    break;
                }
                at += 8 + length as usize + (length as usize & 1);
            }
            found
        }
        _ => false,
    });
    has_frame.then_some(canvas)
}

/// BMP: заголовок файла и DIB (BmpImageFile._open); пиксели verify() не читает.
fn bmp(data: &[u8]) -> Option<(u64, u64)> {
    let header_size = le32(data, 14)?;
    let header = match header_size {
        12 | 40 | 52 | 56 | 64 | 108 | 124 => data.get(18..14 + header_size as usize)?,
        _ => return None,
    };
    let (width, height, bits, compression, colors) = if header_size == 12 {
        (le16(header, 0)?, le16(header, 2)?, le16(header, 6)?, 0, 0)
    } else {
        // Отрицательная высота: строки сверху вниз, размер по модулю.
        let raw = le32(header, 4)?;
        let height = if header[7] == 0xFF { (1u64 << 32) - raw } else { raw };
        (le32(header, 0)?, height, le16(header, 10)?, le32(header, 12)?, le32(header, 28)?)
    };
    if !matches!(bits, 1 | 2 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    match compression {
        // RAW, RLE8, RLE4.
        0..=2 => {}
        // BITFIELDS: маски после короткого заголовка или внутри длинного.
        3 => {
            if !matches!(bits, 16 | 24 | 32) || (header_size == 40 && data.get(54..66).is_none()) {
                return None;
            }
        }
        _ => return None,
    }
    let colors = if colors != 0 { colors } else { 1 << bits };
    if bits <= 8 && !(1..=65536).contains(&colors) {
        return None;
    }
    Some((width, height))
}

/// TIFF: первая IFD целиком, ширина, высота и где лежат данные (полосы или плитки).
fn tiff(data: &[u8]) -> Option<(u64, u64)> {
    let big = data.starts_with(b"MM");
    let u16_at = |at: usize| if big { be16(data, at) } else { le16(data, at) };
    let u32_at = |at: usize| if big { be32(data, at) } else { le32(data, at) };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    let (mut width, mut height, mut located) = (None, None, false);
    for i in 0..count {
        let entry = ifd + 2 + i * 12;
        let (tag, kind, number) = (u16_at(entry)?, u16_at(entry + 2)?, u32_at(entry + 4)?);
        let unit = match kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            // Неизвестный тип Pillow пропускает.
            _ => continue,
        };
        let size = number.checked_mul(unit)? as usize;
        // Значение длиннее 4 байт лежит по смещению и должно быть в файле.
        if size > 4 {
            let offset = u32_at(entry + 8)? as usize;
            data.get(offset..offset.checked_add(size)?)?;
        }
        let value = match (kind, number) {
            (3, 1) => u16_at(entry + 8),
            (4, 1) => u32_at(entry + 8),
            _ => None,
        };
        match tag {
            256 => width = value,
            257 => height = value,
            273 | 324 => located = true,
            _ => {}
        }
    }
    if located { Some((width?, height?)) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    /// Картинки, сохранённые Pillow 12.3, и наименьшая длина начала файла, которую принимает
    /// forms.ImageField (всё короче он отвергает, всё длиннее принимает).
    const SAMPLES: &[(&str, Format, usize, &str)] = &[
        (
            "png",
            Format::Png,
            77,
            "89504e470d0a1a0a0000000d4948445200000005000000040802000000c95162170000001849444154789c63fccf8002981818181891c418b1c823030089c3030567bb51530000000049454e44ae426082",
        ),
        (
            "jpeg",
            Format::Jpeg,
            623,
            "ffd8ffe000104a46494600010100000100010000ffdb004300080606070605080707070909080a0c140d0c0b0b0c1912130f141d1a1f1e1d1a1c1c20242e2720222c231c1c2837292c30313434341f27393d38323c2e333432ffdb0043010909090c0b0c180d0d1832211c213232323232323232323232323232323232323232323232323232323232323232323232323232323232323232323232323232ffc00011080004000503012200021101031101ffc4001f0000010501010101010100000000000000000102030405060708090a0bffc400b5100002010303020403050504040000017d01020300041105122131410613516107227114328191a1082342b1c11552d1f02433627282090a161718191a25262728292a3435363738393a434445464748494a535455565758595a636465666768696a737475767778797a838485868788898a92939495969798999aa2a3a4a5a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae1e2e3e4e5e6e7e8e9eaf1f2f3f4f5f6f7f8f9faffc4001f0100030101010101010101010000000000000102030405060708090a0bffc400b51100020102040403040705040400010277000102031104052131061241510761711322328108144291a1b1c109233352f0156272d10a162434e125f11718191a262728292a35363738393a434445464748494a535455565758595a636465666768696a737475767778797a82838485868788898a92939495969798999aa2a3a4a5a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae2e3e4e5e6e7e8e9eaf2f3f4f5f6f7f8f9faffda000c03010002110311003f00e3198b1c9c7403818e9451457cc9fb82492b23ffd9",
        ),
        (
            "gif",
            Format::Gif,
            36,
            "47494638376105000400810000ff000000ff000000000000002c000000000500040000080c0001081c1860a0c183000202003b",
        ),
        (
            "webp",
            Format::WebP,
            84,
            "524946464c000000574542505650382040000000d001009d012a0500040001402625b00274ba01f80003b000fef2ed77de67fba2f52238b670e6ffcd815cd73eff7ffd1f61f97670d24e3e9707e9707fe9480000",
        ),
        ("webp lossless", Format::WebP, 40, "5249464620000000574542505650384c130000002f04c000000fb0fff31ff31f15def111d1ff6800"),
        (
            "bmp",
            Format::Bmp,
            54,
            "424d760000000000000036000000280000000500000004000000010018000000000040000000c40e0000c40e000000000000000000000000ff0000ff0000ff0000ff0000ff000000ff0000ff0000ff0000ff0000ff000000ff00ff000000ff0000ff0000ff000000ff0000ff0000ff0000ff0000ff00",
        ),
        (
            "tiff",
            Format::Tiff,
            140,
            "49492a00080000000a0000010400010000000500000001010400010000000400000002010300030000008600000003010300010000000100000006010300010000000200000011010400010000008c00000015010300010000000300000016010400010000000400000017010400010000003c0000001c010300010000000100000000000000080008000800ff0000ff0000ff0000ff0000ff0000ff000000ff00ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000ff0000",
        ),
    ];

    #[test]
    fn truncated_files_are_rejected_like_pillow() {
        for (name, format, shortest, text) in SAMPLES {
            let data = hex(text);
            for n in 0..=data.len() {
                let expected = (n >= *shortest).then_some(*format);
                assert_eq!(detect(&data[..n]), expected, "{name}, первые {n} байт из {}", data.len());
            }
        }
    }

    #[test]
    fn html_with_image_magic_is_not_an_image() {
        assert_eq!(detect(b"BM<html><script>alert(document.domain)</script></html>"), None);
        assert_eq!(detect(b"\0\0\x01\0<html></html>"), None);
        assert_eq!(detect(b"GIF89a<html><script>alert(1)</script></html>"), None);
        assert_eq!(detect(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"), None);
        assert_eq!(detect(b"\xff\xd8\xff<html>"), None);
        assert_eq!(detect(b"plain text"), None);
    }

    #[test]
    fn png_checksums_are_verified() {
        let mut data = hex(SAMPLES[0].3);
        assert_eq!(detect(&data), Some(Format::Png));
        // Испорченный байт в данных IDAT: verify() Pillow находит неверную контрольную сумму.
        data[45] ^= 0x01;
        assert_eq!(detect(&data), None);
    }

    #[test]
    fn huge_dimensions_are_a_decompression_bomb() {
        let mut data = hex(SAMPLES[5].3);
        // 40000 × 40000 пикселей в заголовке BMP: больше 2 × MAX_IMAGE_PIXELS.
        data[18..22].copy_from_slice(&40000u32.to_le_bytes());
        data[22..26].copy_from_slice(&40000u32.to_le_bytes());
        assert_eq!(detect(&data), None);
        data[22..26].copy_from_slice(&4000u32.to_le_bytes());
        assert_eq!(detect(&data), Some(Format::Bmp));
    }

    #[test]
    fn extensions_like_validate_image_file_extension() {
        assert_eq!(extension_error("photo.PNG"), None);
        assert_eq!(extension_error("a.b.jpeg"), None);
        assert_eq!(extension_error("..png"), None);
        let error = extension_error("photo.html").unwrap();
        assert!(error.starts_with("Расширение файлов “html” не поддерживается. Разрешенные расширения: avif, avifs, blp,"));
        assert!(error.ends_with(", webp, wmf, emf, xbm, xpm."));
        assert!(extension_error("photo").unwrap().starts_with("Расширение файлов “” не поддерживается."));
        assert!(extension_error(".png").unwrap().starts_with("Расширение файлов “” не поддерживается."));
        assert!(extension_error("photo.").unwrap().starts_with("Расширение файлов “” не поддерживается."));
        assert_eq!(EXTENSIONS.len(), 70);
    }
}
