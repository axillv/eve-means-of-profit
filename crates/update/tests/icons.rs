//! The app icons and README logo are generated from one master logo.

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    const MASTER: &str = "assets/logo.svg";
    const LINUX_SVG: &str = "packaging/linux/eve-means-of-profit.svg";
    const ICON_256: &str = "crates/app/assets/icon-256.png";
    const ICON_ICO: &str = "crates/app/assets/icon.ico";
    const ICON_ICNS: &str = "packaging/macos/icon.icns";
    const README_LOGO: &str = "docs/logo.svg";
    const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const MARKER: &str = "mop-master";

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn read(relative: &str) -> Vec<u8> {
        let path = root().join(relative);
        fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn read_text(relative: &str) -> String {
        String::from_utf8(read(relative))
            .unwrap_or_else(|error| panic!("{relative} is not UTF-8: {error}"))
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    fn master_checksum() -> String {
        let bytes = read(MASTER);
        let mut value: u64 = 0xcbf2_9ce4_8422_2325;
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                index += 1;
                continue;
            }
            value ^= u64::from(bytes[index]);
            value = value.wrapping_mul(0x0000_0100_0000_01b3);
            index += 1;
        }
        format!("{value:016x}")
    }

    #[test]
    fn every_generated_file_carries_the_master_checksum() {
        let checksum = master_checksum();
        for file in [LINUX_SVG, ICON_256, ICON_ICO, ICON_ICNS, README_LOGO] {
            let bytes = read(file);
            assert!(
                contains_bytes(&bytes, checksum.as_bytes()),
                "{file} does not carry checksum {checksum} of {MASTER}; run python3 tools/make-icons.py"
            );
            assert!(
                contains_bytes(&bytes, MARKER.as_bytes()),
                "{file} does not carry the {MARKER} marker"
            );
        }
    }

    #[test]
    fn linux_icon_is_the_64_pixel_badge() {
        let text = read_text(LINUX_SVG);
        for needle in [
            "<svg",
            r#"viewBox="0 0 64 64""#,
            r#"width="64""#,
            r#"height="64""#,
            r#"rx="10""#,
            r##"fill="#131416""##,
            r##"#d2d0cb"##,
            r##"#d6a24a"##,
            "rotate(45)",
            "scale(.86)",
            r#"d="M32 1V30""#,
        ] {
            assert!(
                text.contains(needle),
                "{LINUX_SVG} does not contain {needle}"
            );
        }
    }

    #[test]
    fn readme_logo_is_the_400_pixel_lockup() {
        let text = read_text(README_LOGO);
        for needle in [
            "<svg",
            r#"viewBox="0 0 400 388""#,
            r##"<rect width="400" height="388" fill="#131416""##,
            "rotate(66)",
            "scale(2.5)",
            r#"d="M32 -68V40""#,
            r#"d="M32 -68V38""#,
            r##"fill="#d6a24a""##,
            // A letter of each word of the wordmark.
            "M0 100V0H22L40 30L58 0H80V100H58V40L40 68L22 40V100Z",
            "M16 0H52L68 16V84L52 100H16L0 84V16ZM22 22V78H46V22Z",
            "M0 0H54V22H22V40H48V62H22V100H0Z",
        ] {
            assert!(
                text.contains(needle),
                "{README_LOGO} does not contain {needle}"
            );
        }
    }

    #[test]
    fn window_icon_is_a_256_pixel_rgba_png() {
        let png = decode_png(&read(ICON_256));
        assert_eq!((png.width, png.height), (256, 256));
        assert_eq!(png.alpha(2, 2), 0, "corner is not transparent");
        assert_eq!(png.alpha(0, 0), 0, "outer corner is not transparent");
        assert_eq!(png.alpha(128, 128), 255, "centre is not opaque");
    }

    #[test]
    fn windows_icon_holds_five_png_images_in_order() {
        let data = read(ICON_ICO);
        let entries = ico_entries(&data);
        let sizes: Vec<usize> = entries.iter().map(|entry| entry.size).collect();
        assert_eq!(sizes, vec![256, 48, 32, 24, 16]);
        for entry in &entries {
            let expected = u32::try_from(entry.size).unwrap();
            assert_eq!(entry.bits, 32, "ICO entry {} is not 32-bit", entry.size);
            assert!(
                entry.data.starts_with(PNG_SIGNATURE),
                "ICO entry {} is not a PNG",
                entry.size
            );
            assert_eq!(png_dimensions(entry.data), (expected, expected));
        }
        assert_eq!(
            entries[0].data,
            read(ICON_256).as_slice(),
            "the 256 entry differs from {ICON_256}"
        );
    }

    #[test]
    fn macos_icon_holds_every_size_with_its_margin() {
        let data = read(ICON_ICNS);
        let chunks = icns_chunks(&data);
        let kinds: Vec<&[u8]> = chunks.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            vec![
                b"ic12".as_slice(),
                b"ic07".as_slice(),
                b"ic13".as_slice(),
                b"ic08".as_slice(),
                b"ic04".as_slice(),
                b"ic14".as_slice(),
                b"ic09".as_slice(),
                b"ic05".as_slice(),
                b"ic10".as_slice(),
                b"ic11".as_slice(),
            ]
        );
        for (kind, payload) in &chunks {
            let name = String::from_utf8_lossy(kind);
            let png_size = match *kind {
                b"ic12" => Some(64),
                b"ic07" => Some(128),
                b"ic13" | b"ic08" => Some(256),
                b"ic14" | b"ic09" => Some(512),
                b"ic10" => Some(1024),
                b"ic11" => Some(32),
                _ => None,
            };
            if let Some(size) = png_size {
                assert!(payload.starts_with(PNG_SIGNATURE), "{name} is not a PNG");
                assert_eq!(
                    png_dimensions(payload),
                    (size, size),
                    "{name} has the wrong size"
                );
            } else {
                let size = match *kind {
                    b"ic04" => 16,
                    b"ic05" => 32,
                    _ => panic!("unexpected ICNS chunk {name}"),
                };
                let channels = decode_argb(payload, size);
                let alpha = &channels[0];
                assert_eq!(alpha[0], 0, "{name} corner is not transparent");
                assert_eq!(
                    alpha[size * size - 1],
                    0,
                    "{name} corner is not transparent"
                );
                assert_eq!(
                    alpha[(size / 2) * size + size / 2],
                    255,
                    "{name} centre is not opaque"
                );
            }
        }
        let large = chunks
            .iter()
            .find(|(kind, _)| *kind == b"ic10")
            .map(|(_, payload)| decode_png(payload))
            .expect("ic10 is missing");
        assert_eq!(large.alpha(99, 512), 0, "the margin is under 100 pixels");
        assert_eq!(large.alpha(101, 512), 255, "the margin is over 100 pixels");
        // The corner radius is 185.4, so its edge crosses the diagonal at 154.
        assert_eq!(large.alpha(148, 148), 0, "the corner is too sharp");
        assert_eq!(large.alpha(160, 160), 255, "the corner is too round");
    }

    #[test]
    fn each_build_path_names_its_generated_file() {
        let cases: [(&str, &[&str]); 5] = [
            ("crates/app/build.rs", &["assets/icon.ico"]),
            ("packaging/macos/bundle.sh", &["icon.icns"]),
            (
                "packaging/macos/Info.plist",
                &["CFBundleIconFile", "<string>icon</string>"],
            ),
            (
                ".github/workflows/release.yml",
                &["packaging/linux/eve-means-of-profit.svg"],
            ),
            ("README.md", &["docs/logo.svg"]),
        ];
        for (file, needles) in cases {
            let text = read_text(file);
            for needle in needles {
                assert!(text.contains(needle), "{file} does not name {needle}");
            }
        }
    }

    struct Png {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    }

    impl Png {
        fn alpha(&self, x: usize, y: usize) -> u8 {
            let width = usize::try_from(self.width).unwrap();
            self.pixels[(y * width + x) * 4 + 3]
        }
    }

    fn png_chunks(data: &[u8]) -> Vec<(&[u8], &[u8])> {
        assert!(data.starts_with(PNG_SIGNATURE), "missing PNG signature");
        let mut chunks = Vec::new();
        let mut offset = PNG_SIGNATURE.len();
        while offset + 12 <= data.len() {
            let length = be32(&data[offset..offset + 4]);
            let kind = &data[offset + 4..offset + 8];
            assert!(
                offset + 12 + length <= data.len(),
                "PNG chunk runs past the file"
            );
            chunks.push((kind, &data[offset + 8..offset + 8 + length]));
            offset += 12 + length;
            if kind == b"IEND" {
                break;
            }
        }
        assert_eq!(offset, data.len(), "PNG chunks do not fill the file");
        chunks
    }

    fn png_header(payload: &[u8]) -> (u32, u32) {
        assert_eq!(payload.len(), 13, "bad PNG header length");
        assert_eq!(payload[8], 8, "PNG is not 8-bit");
        assert_eq!(payload[9], 6, "PNG is not RGBA");
        assert_eq!(payload[12], 0, "PNG is interlaced");
        let width = u32::try_from(be32(&payload[0..4])).unwrap();
        let height = u32::try_from(be32(&payload[4..8])).unwrap();
        (width, height)
    }

    fn png_dimensions(data: &[u8]) -> (u32, u32) {
        let chunks = png_chunks(data);
        let header = chunks
            .iter()
            .find(|(kind, _)| *kind == b"IHDR")
            .expect("PNG has no IHDR chunk")
            .1;
        png_header(header)
    }

    fn decode_png(data: &[u8]) -> Png {
        let chunks = png_chunks(data);
        let header = chunks
            .iter()
            .find(|(kind, _)| *kind == b"IHDR")
            .expect("PNG has no IHDR chunk")
            .1;
        let (width, height) = png_header(header);
        let mut compressed = Vec::new();
        for (kind, payload) in &chunks {
            if *kind == b"IDAT" {
                compressed.extend_from_slice(payload);
            }
        }
        let raw = zlib_decompress(&compressed);
        let stride = usize::try_from(width).unwrap() * 4;
        let rows = usize::try_from(height).unwrap();
        assert_eq!(
            raw.len(),
            rows * (stride + 1),
            "PNG scanline data has the wrong length"
        );
        let mut pixels = vec![0u8; rows * stride];
        let mut previous = vec![0u8; stride];
        let mut row = 0;
        while row < rows {
            let start = row * (stride + 1);
            let filter = raw[start];
            let mut line = raw[start + 1..start + 1 + stride].to_vec();
            unfilter(filter, &mut line, &previous);
            pixels[row * stride..(row + 1) * stride].copy_from_slice(&line);
            previous = line;
            row += 1;
        }
        Png {
            width,
            height,
            pixels,
        }
    }

    fn unfilter(filter: u8, line: &mut [u8], previous: &[u8]) {
        let stride = line.len();
        match filter {
            0 => {}
            1 => {
                let mut i = 4;
                while i < stride {
                    line[i] = line[i].wrapping_add(line[i - 4]);
                    i += 1;
                }
            }
            2 => {
                let mut i = 0;
                while i < stride {
                    line[i] = line[i].wrapping_add(previous[i]);
                    i += 1;
                }
            }
            3 => {
                let mut i = 0;
                while i < stride {
                    let left = if i >= 4 { u16::from(line[i - 4]) } else { 0 };
                    let above = u16::from(previous[i]);
                    let average = u8::try_from((left + above) / 2).unwrap();
                    line[i] = line[i].wrapping_add(average);
                    i += 1;
                }
            }
            4 => {
                let mut i = 0;
                while i < stride {
                    let left = if i >= 4 { i16::from(line[i - 4]) } else { 0 };
                    let above = i16::from(previous[i]);
                    let corner = if i >= 4 {
                        i16::from(previous[i - 4])
                    } else {
                        0
                    };
                    let estimate = left + above - corner;
                    let dl = (estimate - left).abs();
                    let da = (estimate - above).abs();
                    let dc = (estimate - corner).abs();
                    let predictor = if dl <= da && dl <= dc {
                        left
                    } else if da <= dc {
                        above
                    } else {
                        corner
                    };
                    line[i] = line[i].wrapping_add(u8::try_from(predictor).unwrap());
                    i += 1;
                }
            }
            _ => panic!("unsupported PNG filter {filter}"),
        }
    }

    struct IcoEntry<'a> {
        size: usize,
        bits: u16,
        data: &'a [u8],
    }

    fn ico_entries(data: &[u8]) -> Vec<IcoEntry<'_>> {
        assert!(data.len() >= 6, "ICO header is too short");
        assert_eq!(&data[0..2], &[0, 0], "ICO reserved field is set");
        assert_eq!(&data[2..4], &[1, 0], "ICO type is not an icon");
        let count = usize::from(u16::from_le_bytes(data[4..6].try_into().unwrap()));
        assert!(data.len() >= 6 + count * 16, "ICO directory is cut short");
        let mut entries = Vec::new();
        let directory = &data[6..6 + count * 16];
        for (index, entry) in directory.chunks(16).enumerate() {
            let width = if entry[0] == 0 {
                256
            } else {
                usize::from(entry[0])
            };
            let height = if entry[1] == 0 {
                256
            } else {
                usize::from(entry[1])
            };
            assert_eq!(width, height, "ICO entry {index} is not square");
            assert_eq!(entry[2], 0, "ICO entry {index} has a palette");
            assert_eq!(entry[3], 0, "ICO entry {index} reserved byte is set");
            let planes = u16::from_le_bytes(entry[4..6].try_into().unwrap());
            assert_eq!(planes, 1, "ICO entry {index} has the wrong plane count");
            let bits = u16::from_le_bytes(entry[6..8].try_into().unwrap());
            let size = be_le32(&entry[8..12]);
            let offset = be_le32(&entry[12..16]);
            assert!(
                offset + size <= data.len(),
                "ICO entry {index} runs past the file"
            );
            entries.push(IcoEntry {
                size: width,
                bits,
                data: &data[offset..offset + size],
            });
        }
        entries
    }

    fn icns_chunks(data: &[u8]) -> Vec<(&[u8], &[u8])> {
        assert!(data.len() >= 8, "ICNS header is too short");
        assert_eq!(&data[0..4], b"icns", "ICNS magic is missing");
        assert_eq!(
            be32(&data[4..8]),
            data.len(),
            "ICNS declared length differs"
        );
        let mut chunks = Vec::new();
        let mut offset = 8;
        while offset < data.len() {
            assert!(offset + 8 <= data.len(), "ICNS chunk header is cut short");
            let kind = &data[offset..offset + 4];
            let length = be32(&data[offset + 4..offset + 8]);
            assert!(length >= 8, "ICNS chunk {kind:?} is too short");
            assert!(
                offset + length <= data.len(),
                "ICNS chunk {kind:?} runs past the file"
            );
            chunks.push((kind, &data[offset + 8..offset + length]));
            offset += length;
        }
        chunks
    }

    fn decode_argb(payload: &[u8], size: usize) -> [Vec<u8>; 4] {
        assert_eq!(&payload[0..4], b"ARGB", "ARGB chunk has no marker");
        let mut position = 4;
        let mut channels: [Vec<u8>; 4] = std::array::from_fn(|_| Vec::new());
        for channel in &mut channels {
            while channel.len() < size * size {
                let control = payload[position];
                position += 1;
                if control <= 0x7f {
                    let count = usize::from(control) + 1;
                    let end = position + count;
                    assert!(end <= payload.len(), "ARGB literal runs past the chunk");
                    channel.extend_from_slice(&payload[position..end]);
                    position = end;
                } else {
                    let count = usize::from(control - 125);
                    let value = payload[position];
                    position += 1;
                    assert!(
                        channel.len() + count <= size * size,
                        "ARGB repeat overflows a channel"
                    );
                    channel.resize(channel.len() + count, value);
                }
            }
            assert_eq!(
                channel.len(),
                size * size,
                "ARGB channel has the wrong length"
            );
        }
        assert_eq!(position, payload.len(), "ARGB chunk has trailing bytes");
        channels
    }

    fn be32(bytes: &[u8]) -> usize {
        usize::try_from(u32::from_be_bytes(bytes.try_into().unwrap())).unwrap()
    }

    fn be_le32(bytes: &[u8]) -> usize {
        usize::try_from(u32::from_le_bytes(bytes.try_into().unwrap())).unwrap()
    }

    struct Bits<'a> {
        data: &'a [u8],
        bit: usize,
    }

    impl<'a> Bits<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, bit: 0 }
        }

        fn read(&mut self, count: u32) -> u32 {
            let mut value = 0u32;
            for index in 0..count {
                let byte = self.data[self.bit / 8];
                let bit = u32::from((byte >> (self.bit % 8)) & 1);
                value |= bit << index;
                self.bit += 1;
            }
            value
        }

        fn align(&mut self) {
            if !self.bit.is_multiple_of(8) {
                self.bit += 8 - self.bit % 8;
            }
        }
    }

    struct Huffman {
        counts: [u16; 16],
        symbols: Vec<u16>,
    }

    impl Huffman {
        fn new(lengths: &[u8]) -> Self {
            let mut counts = [0u16; 16];
            for &length in lengths {
                if length > 0 {
                    counts[usize::from(length)] += 1;
                }
            }
            let mut offsets = [0usize; 16];
            let mut total = 0usize;
            for length in 1..16 {
                offsets[length] = total;
                total += usize::from(counts[length]);
            }
            let mut symbols = vec![0u16; total];
            for (symbol, &length) in lengths.iter().enumerate() {
                if length > 0 {
                    let index = usize::from(length);
                    symbols[offsets[index]] = u16::try_from(symbol).unwrap();
                    offsets[index] += 1;
                }
            }
            Self { counts, symbols }
        }

        fn decode(&self, bits: &mut Bits) -> u16 {
            let mut code = 0i32;
            let mut first = 0i32;
            let mut index = 0usize;
            for length in 1..16 {
                code |= i32::try_from(bits.read(1)).unwrap();
                let count = i32::from(self.counts[length]);
                if code - count < first {
                    let offset = usize::try_from(code - first).unwrap();
                    return self.symbols[index + offset];
                }
                index += usize::try_from(count).unwrap();
                first += count;
                first <<= 1;
                code <<= 1;
            }
            panic!("invalid Huffman code");
        }
    }

    fn fixed_trees() -> (Huffman, Huffman) {
        let mut lengths = vec![0u8; 288];
        for (symbol, length) in lengths.iter_mut().enumerate() {
            *length = if (144..=279).contains(&symbol) {
                if symbol < 256 { 9 } else { 7 }
            } else {
                8
            };
        }
        (Huffman::new(&lengths), Huffman::new(&[5u8; 32]))
    }

    fn dynamic_trees(bits: &mut Bits) -> (Huffman, Huffman) {
        const ORDER: [usize; 19] = [
            16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
        ];
        let lit_count = usize::try_from(bits.read(5)).unwrap() + 257;
        let dist_count = usize::try_from(bits.read(5)).unwrap() + 1;
        let code_count = usize::try_from(bits.read(4)).unwrap() + 4;
        let mut code_lengths = [0u8; 19];
        for &order in ORDER.iter().take(code_count) {
            code_lengths[order] = u8::try_from(bits.read(3)).unwrap();
        }
        let code_tree = Huffman::new(&code_lengths);
        let total = lit_count + dist_count;
        let mut lengths = Vec::with_capacity(total);
        while lengths.len() < total {
            let symbol = code_tree.decode(bits);
            match symbol {
                0..=15 => lengths.push(u8::try_from(symbol).unwrap()),
                16 => {
                    let previous = *lengths.last().expect("repeat without a previous length");
                    let repeat = usize::try_from(bits.read(2)).unwrap() + 3;
                    lengths.resize(lengths.len() + repeat, previous);
                }
                17 | 18 => {
                    let (extra_bits, base) = if symbol == 17 { (3, 3) } else { (7, 11) };
                    let repeat = usize::try_from(bits.read(extra_bits)).unwrap() + base;
                    lengths.resize(lengths.len() + repeat, 0);
                }
                symbol => panic!("bad code-length symbol {symbol}"),
            }
        }
        assert_eq!(lengths.len(), total, "too many code lengths");
        (
            Huffman::new(&lengths[..lit_count]),
            Huffman::new(&lengths[lit_count..]),
        )
    }

    fn zlib_decompress(data: &[u8]) -> Vec<u8> {
        assert!(data.len() >= 6, "zlib stream is too short");
        assert_eq!(data[0] & 0x0f, 8, "not a deflate stream");
        let header = (u16::from(data[0]) << 8) | u16::from(data[1]);
        assert_eq!(header % 31, 0, "bad zlib header check");
        assert_eq!(data[1] & 0x20, 0, "unexpected preset dictionary");
        let mut bits = Bits::new(&data[2..]);
        let mut out = Vec::new();
        loop {
            let last = bits.read(1) == 1;
            match bits.read(2) {
                0 => inflate_stored(&mut bits, &mut out),
                1 => {
                    let (lit, dist) = fixed_trees();
                    inflate_block(&mut bits, &lit, &dist, &mut out);
                }
                2 => {
                    let (lit, dist) = dynamic_trees(&mut bits);
                    inflate_block(&mut bits, &lit, &dist, &mut out);
                }
                _ => panic!("invalid deflate block type"),
            }
            if last {
                break;
            }
        }
        out
    }

    fn inflate_stored(bits: &mut Bits, out: &mut Vec<u8>) {
        bits.align();
        let length = bits.read(16);
        let complement = bits.read(16);
        assert_eq!(length ^ 0xffff, complement, "stored block lengths differ");
        for _ in 0..length {
            out.push(u8::try_from(bits.read(8)).unwrap());
        }
    }

    fn inflate_block(bits: &mut Bits, lit: &Huffman, dist: &Huffman, out: &mut Vec<u8>) {
        const LENGTH_BASE: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const LENGTH_EXTRA: [u32; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        const DIST_BASE: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        const DIST_EXTRA: [u32; 30] = [
            0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
            12, 13, 13,
        ];
        loop {
            let symbol = usize::from(lit.decode(bits));
            if symbol < 256 {
                out.push(u8::try_from(symbol).unwrap());
            } else if symbol == 256 {
                break;
            } else {
                let index = symbol - 257;
                let length = usize::from(LENGTH_BASE[index])
                    + usize::try_from(bits.read(LENGTH_EXTRA[index])).unwrap();
                let dist_symbol = usize::from(dist.decode(bits));
                let distance = usize::from(DIST_BASE[dist_symbol])
                    + usize::try_from(bits.read(DIST_EXTRA[dist_symbol])).unwrap();
                assert!(distance <= out.len(), "deflate distance is past the output");
                let start = out.len() - distance;
                for offset in 0..length {
                    let byte = out[start + offset];
                    out.push(byte);
                }
            }
        }
    }
}
