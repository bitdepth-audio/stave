use std::io::Cursor;

use super::*;

/// A RIFF/WAVE file of `chunks`, in order (odd bodies padded).
fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    for (id, b) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(b.len() as u32).to_le_bytes());
        body.extend_from_slice(b);
        body.resize(body.len() + b.len() % 2, 0);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// A 16-byte format chunk: two channels at 44.1 kHz, `bits` a sample in
/// frames of `bytes` bytes a channel.
fn format(tag: u16, bits: u16, bytes: u16) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&tag.to_le_bytes());
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&44_100u32.to_le_bytes());
    f.extend_from_slice(&(44_100 * 2 * u32::from(bytes)).to_le_bytes());
    f.extend_from_slice(&(2 * bytes).to_le_bytes());
    f.extend_from_slice(&bits.to_le_bytes());
    f
}

/// `WAVE_FORMAT_EXTENSIBLE` for sub-format `tag`: `valid` bits of a
/// `bits`-bit container.
fn extensible(tag: u16, bits: u16, valid: u16) -> Vec<u8> {
    let mut f = format(0xFFFE, bits, bits / 8);
    f.extend_from_slice(&22u16.to_le_bytes());
    f.extend_from_slice(&valid.to_le_bytes());
    f.extend_from_slice(&3u32.to_le_bytes());
    f.extend_from_slice(&tag.to_le_bytes());
    f.extend_from_slice(&[0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    f
}

/// `values` as little-endian integers of `bytes` bytes.
fn integers(bytes: usize, values: &[i32]) -> Vec<u8> {
    let le = |v: &i32| v.to_le_bytes()[..bytes].to_vec();
    values.iter().flat_map(le).collect()
}

/// The file's samples, interleaved.
fn samples(file: &[u8]) -> Result<Vec<f32>, Error> {
    let audio = read(&mut Cursor::new(file))?;
    let frames = audio.channels[0].len();
    Ok((0..frames)
        .flat_map(|i| audio.channels.iter().map(move |c| c[i]))
        .collect())
}

/// `values` over 2^(`bits` − 1).
fn scaled(bits: u32, values: &[i32]) -> Vec<f32> {
    let scale = 1.0 / (1i64 << (bits - 1)) as f32;
    values.iter().map(|&v| v as f32 * scale).collect()
}

const I16: [i32; 6] = [0, 1000, -1000, 32_767, -32_768, 12_345];
const I24: [i32; 6] = [0, 1, -1, 8_388_607, -8_388_608, 1_234_567];
const F32: [f32; 6] = [0.0, 0.5, -1.0, 1.5, -0.25, 1.0e-3];

fn bits(x: &[f32]) -> Vec<u32> {
    x.iter().map(|x| x.to_bits()).collect()
}

/// The code of `bytes` bytes that `sample` stores.
fn code_of(sample: Sample, bytes: &[u8]) -> i32 {
    match sample {
        Sample::U8 => i32::from(bytes[0]) - 128,
        _ => {
            let mut b = [0u8; 4];
            b[4 - bytes.len()..].copy_from_slice(bytes);
            i32::from_le_bytes(b) >> (8 * (4 - bytes.len()))
        }
    }
}

/// Every integer code reads to a sample that writes back as the same
/// code: all of them at 8, 16 and 24 bits, and at 32 bits every code an
/// f32 holds (24 significant bits).
#[test]
fn every_code_reads_and_writes_back_as_itself() {
    let mut out = Vec::new();
    let mut trip = |sample: Sample, code: i32| {
        let stored = match sample {
            Sample::U8 => vec![(code + 128) as u8],
            _ => code.to_le_bytes()[..sample.bytes()].to_vec(),
        };
        out.clear();
        sample.put(sample.get(&stored), &mut out);
        assert_eq!(out, stored, "{sample:?} {code}");
    };
    for code in -128..=127 {
        trip(Sample::U8, code);
    }
    for code in i32::from(i16::MIN)..=i32::from(i16::MAX) {
        trip(Sample::I16, code);
    }
    for code in -(1 << 23)..(1 << 23) {
        trip(Sample::I24, code);
    }
    for top in (-(1 << 23)..(1 << 23)).step_by(251) {
        trip(Sample::I32, top << 8);
    }
    for code in [0, 1, -1, 255, -255, (1 << 24) - 1, 1 - (1 << 24), i32::MIN] {
        trip(Sample::I32, code);
    }
}

/// The scale: a code of n bits is the sample code / 2^(n−1). Full scale
/// down is the bottom code, full scale up clips to the top one, a half
/// rounds away from zero, and what is beyond full scale clips.
#[test]
fn an_integer_code_is_the_sample_times_two_to_the_bits_less_one() {
    for (sample, n) in [
        (Sample::U8, 8u32),
        (Sample::I16, 16),
        (Sample::I24, 24),
        (Sample::I32, 32),
    ] {
        let full = 1i64 << (n - 1);
        let code = |x: f32| {
            let mut out = Vec::new();
            sample.put(x, &mut out);
            assert_eq!(out.len(), sample.bytes());
            i64::from(code_of(sample, &out))
        };
        assert_eq!(code(0.0), 0, "{sample:?}");
        assert_eq!(code(0.5), full / 2, "{sample:?}");
        assert_eq!(code(-0.5), -full / 2, "{sample:?}");
        assert_eq!(code(-1.0), -full, "{sample:?}");
        assert_eq!(code(1.0), full - 1, "{sample:?}");
        assert_eq!(code(3.0), full - 1, "{sample:?}");
        assert_eq!(code(-3.0), -full, "{sample:?}");
        assert_eq!(code(f32::NAN), 0, "{sample:?}");
        // Halves away from zero: a code and a half up, and down.
        let half = 1.5 / full as f32;
        assert_eq!((code(half), code(-half)), (2, -2), "{sample:?}");
        // The bottom code reads as full scale, the top one a step under it.
        let read = |code: i64| {
            let stored = match sample {
                Sample::U8 => vec![(code + 128) as u8],
                _ => (code as i32).to_le_bytes()[..sample.bytes()].to_vec(),
            };
            sample.get(&stored)
        };
        assert_eq!(read(-full), -1.0, "{sample:?}");
        assert_eq!(read(full / 2), 0.5, "{sample:?}");
        assert_eq!(read(full - 1), ((full - 1) as f32) / full as f32);
    }
}

/// Float samples are stored as they are: every bit of an f32 comes back,
/// beyond full scale, denormal, signed zero and infinite too, through
/// 32 bits and through 64.
#[test]
fn float_samples_come_back_to_the_bit() {
    let values = [
        0.0,
        -0.0,
        0.5,
        -1.0,
        1.5,
        -2.0,
        1.0e-7,
        f32::MIN_POSITIVE,
        f32::MIN_POSITIVE / 8.0,
        f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.999_999_9,
        -0.333_333_34,
    ];
    for sample in [Sample::F32, Sample::F64] {
        let mut stored = Vec::new();
        sample.encode(values, &mut stored);
        assert_eq!(stored.len(), values.len() * sample.bytes());
        let back: Vec<f32> = stored
            .chunks_exact(sample.bytes())
            .map(|b| sample.get(b))
            .collect();
        assert_eq!(bits(&back), bits(&values), "{sample:?}");
    }
    let mut stored = Vec::new();
    Sample::F64.put(0.1, &mut stored);
    assert_eq!(stored, f64::from(0.1f32).to_le_bytes());
}

/// Every kind of file, written and read whole: the samples that come
/// back write the same file again, byte for byte, and read the same
/// again, bit for bit. (At 32-bit integers an f32 holds 24 of a code's
/// bits, so it is the file read once that writes itself again.)
#[test]
fn every_format_round_trips_through_a_file() {
    let channels: Vec<Vec<f32>> = (0..3)
        .map(|c| {
            (0..1001)
                .map(|i| ((i * (c + 3)) as f32 * 0.01).sin() * 1.2)
                .collect()
        })
        .collect();
    let written = |channels: &[Vec<f32>], sample: Sample| {
        let mut file = Vec::new();
        write(&mut file, 96_000, sample, channels).unwrap();
        file
    };
    for sample in Sample::ALL {
        let first = written(&channels, sample);
        let read_first = read(&mut Cursor::new(&first)).unwrap();
        assert_eq!(read_first.sample_rate, 96_000);
        assert_eq!(read_first.channels.len(), 3);
        let second = written(&read_first.channels, sample);
        let read_second = read(&mut Cursor::new(&second)).unwrap();
        for (a, b) in read_first.channels.iter().zip(&read_second.channels) {
            assert_eq!(bits(a), bits(b), "{sample:?}");
        }
        assert_eq!(second, written(&read_second.channels, sample), "{sample:?}");
        if sample != Sample::I32 {
            assert_eq!(first, second, "{sample:?}");
        }
        let header = Header::read(&mut Cursor::new(&first)).unwrap();
        assert_eq!(header.format.sample, sample);
        assert_eq!(header.frames, 1001);
        // What was written, to the format's precision (and an f32's).
        let step = match sample {
            Sample::F32 | Sample::F64 => 0.0,
            _ => 1.0 / (1u64 << (8 * sample.bytes() - 1)) as f32 + f32::EPSILON,
        };
        for (got, want) in read_first.channels.iter().zip(&channels) {
            for (g, w) in got.iter().zip(want) {
                let w = if step > 0.0 { w.clamp(-1.0, 1.0) } else { *w };
                assert!((g - w).abs() <= step, "{sample:?}: {g} vs {w}");
            }
        }
    }
}

/// The header is the plain 44 bytes whatever the format, the samples
/// follow packed, and an odd length is padded (and the pad counted).
#[test]
fn the_header_is_the_plain_44_bytes() {
    for (sample, tag, bytes) in [
        (Sample::U8, 1u16, 1u16),
        (Sample::I16, 1, 2),
        (Sample::I24, 1, 3),
        (Sample::I32, 1, 4),
        (Sample::F32, 3, 4),
        (Sample::F64, 3, 8),
    ] {
        for frames in [3u32, 4] {
            let channel = vec![0.25f32; frames as usize];
            let mut file = Vec::new();
            write(&mut file, 48_000, sample, &[&channel, &channel, &channel]).unwrap();
            let data = frames * 3 * u32::from(bytes);
            let pad = data % 2;
            let mut head = b"RIFF".to_vec();
            head.extend_from_slice(&(36 + data + pad).to_le_bytes());
            head.extend_from_slice(b"WAVEfmt ");
            head.extend_from_slice(&16u32.to_le_bytes());
            head.extend_from_slice(&tag.to_le_bytes());
            head.extend_from_slice(&3u16.to_le_bytes());
            head.extend_from_slice(&48_000u32.to_le_bytes());
            head.extend_from_slice(&(48_000 * 3 * u32::from(bytes)).to_le_bytes());
            head.extend_from_slice(&(3 * bytes).to_le_bytes());
            head.extend_from_slice(&(8 * bytes).to_le_bytes());
            head.extend_from_slice(b"data");
            head.extend_from_slice(&data.to_le_bytes());
            assert_eq!(head.len(), HEADER);
            assert_eq!(file[..HEADER], head[..], "{sample:?}");
            assert_eq!(file.len(), HEADER + (data + pad) as usize, "{sample:?}");
            assert_eq!(samples(&file).unwrap(), vec![0.25; 3 * frames as usize]);
        }
    }
    let stereo = Format {
        rate: 48_000,
        channels: 2,
        sample: Sample::F32,
    };
    // A length not known yet: both sizes are all ones.
    let open = stereo.header(None).unwrap();
    assert_eq!(open[4..8], [0xFF; 4]);
    assert_eq!(open[40..44], [0xFF; 4]);
    assert_eq!(open[8..40], stereo.header(Some(0)).unwrap()[8..40]);
    // Four gigabytes do not fit.
    assert!(stereo.header(Some((1 << 29) - 9)).is_ok());
    assert!(matches!(stereo.header(Some(1 << 29)), Err(Error::TooLong)));
    assert!(matches!(stereo.header(Some(u64::MAX)), Err(Error::TooLong)));
    let wide = Format {
        channels: 40_000,
        ..stereo
    };
    assert!(matches!(
        wide.header(Some(1)),
        Err(Error::TooManyChannels { channels: 40_000 })
    ));
}

/// A 24-bit header with four-byte frames: each sample is the first three
/// bytes of its slot, whatever the fourth holds. (Read three bytes at a
/// time, across the frames, it played as noise.)
#[test]
fn twenty_four_bits_in_four_byte_frames() {
    let slots: Vec<u8> = I24
        .iter()
        .flat_map(|v| (*v as u32 & 0x00FF_FFFF | 0x5A00_0000).to_le_bytes())
        .collect();
    let wide = riff(&[(b"fmt ", format(1, 24, 4)), (b"data", slots)]);
    let packed = riff(&[(b"fmt ", format(1, 24, 3)), (b"data", integers(3, &I24))]);
    assert_eq!(samples(&wide).unwrap(), scaled(24, &I24));
    assert_eq!(samples(&wide).unwrap(), samples(&packed).unwrap());
    let header = Header::read(&mut Cursor::new(&wide)).unwrap();
    assert_eq!((header.frames, header.frame_bytes()), (3, 8));
    assert_eq!(header.format.sample, Sample::I24);
    // From the second frame, and past the end.
    let (mut a, mut b) = ([9.0; 3], [9.0; 3]);
    header
        .read_frames(
            &mut Cursor::new(&wide),
            1,
            &mut [&mut a, &mut b],
            &mut Vec::new(),
        )
        .unwrap();
    let want = scaled(24, &I24);
    assert_eq!(a, [want[2], want[4], 0.0]);
    assert_eq!(b, [want[3], want[5], 0.0]);
    // 16 bits in four-byte frames, the same way.
    let sixteen: Vec<u8> = I16
        .iter()
        .flat_map(|v| (*v as u16 as u32 | 0x5A5A_0000).to_le_bytes())
        .collect();
    let wide = riff(&[(b"fmt ", format(1, 16, 4)), (b"data", sixteen)]);
    assert_eq!(samples(&wide).unwrap(), scaled(16, &I16));
}

/// A block align that cannot be the frame's length is not believed: the
/// samples are packed.
#[test]
fn a_block_align_that_cannot_hold_the_frame_is_not_believed() {
    let plain = riff(&[(b"fmt ", format(1, 16, 2)), (b"data", integers(2, &I16))]);
    // Offset 32 is the block align, 28 the byte rate.
    for align in [0u16, 2, 5, 7, 18] {
        let mut file = plain.clone();
        file[32..34].copy_from_slice(&align.to_le_bytes());
        file[28..32].copy_from_slice(&[1, 0, 0, 0]);
        assert_eq!(samples(&file).unwrap(), scaled(16, &I16), "align {align}");
    }
}

/// `WAVE_FORMAT_EXTENSIBLE` reads by its sub-format, and valid bits
/// fewer than the container's sit at its top: the container read whole.
#[test]
fn extensible_headers_read_by_their_sub_format() {
    let wide = |tag: u16, bits: u16, valid: u16, data: Vec<u8>| {
        riff(&[(b"fmt ", extensible(tag, bits, valid)), (b"data", data)])
    };
    assert_eq!(
        samples(&wide(1, 16, 16, integers(2, &I16))).unwrap(),
        scaled(16, &I16)
    );
    assert_eq!(
        samples(&wide(1, 24, 24, integers(3, &I24))).unwrap(),
        scaled(24, &I24)
    );
    let floats: Vec<u8> = F32.iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(samples(&wide(3, 32, 32, floats)).unwrap(), F32);
    let doubles: Vec<u8> = F32
        .iter()
        .flat_map(|v| f64::from(*v).to_le_bytes())
        .collect();
    assert_eq!(samples(&wide(3, 64, 64, doubles)).unwrap(), F32);
    let left_justified: Vec<i32> = I24.iter().map(|v| v << 8).collect();
    assert_eq!(
        samples(&wide(1, 32, 24, integers(4, &left_justified))).unwrap(),
        scaled(24, &I24)
    );
    // A sub-format that is neither PCM nor float, and a format chunk too
    // short to hold one.
    assert!(matches!(
        samples(&wide(2, 16, 16, vec![0; 8])),
        Err(Error::Unsupported { tag: 2, bits: 16 })
    ));
    let short = riff(&[(b"fmt ", format(0xFFFE, 16, 2)), (b"data", vec![0; 8])]);
    assert!(matches!(
        samples(&short),
        Err(Error::Unsupported {
            tag: 0xFFFE,
            bits: 16
        })
    ));
}

/// A depth that does not fill its bytes is at their top: 12 bits in two
/// bytes and 20 in three read as the 16 and 24 they are stored in.
#[test]
fn a_depth_that_does_not_fill_its_bytes_is_at_their_top() {
    let twelve: Vec<i32> = [0, 1, -1, 2047, -2048, 1000]
        .iter()
        .map(|v| v << 4)
        .collect();
    let file = riff(&[(b"fmt ", format(1, 12, 2)), (b"data", integers(2, &twelve))]);
    assert_eq!(
        samples(&file).unwrap(),
        scaled(12, &[0, 1, -1, 2047, -2048, 1000])
    );
    let twenty: Vec<i32> = [0, 1, -1, 524_287, -524_288, 1000]
        .iter()
        .map(|v| v << 4)
        .collect();
    let file = riff(&[(b"fmt ", format(1, 20, 3)), (b"data", integers(3, &twenty))]);
    assert_eq!(
        samples(&file).unwrap(),
        scaled(20, &[0, 1, -1, 524_287, -524_288, 1000])
    );
    let eight = riff(&[
        (b"fmt ", format(1, 8, 1)),
        (b"data", vec![128, 129, 127, 255, 0, 192]),
    ]);
    assert_eq!(
        samples(&eight).unwrap(),
        scaled(8, &[0, 1, -1, 127, -128, 64])
    );
}

/// Odd-sized chunks are followed by a pad byte the size does not count:
/// the chunks after one are found, before the format, between it and
/// the samples, and after them.
#[test]
fn odd_chunks_are_padded() {
    let file = riff(&[
        (b"note", vec![1, 2, 3]),
        (b"fmt ", format(1, 16, 2)),
        (b"LIST", vec![7; 5]),
        (b"data", integers(2, &I16)),
        (b"tail", vec![9]),
    ]);
    assert_eq!(samples(&file).unwrap(), scaled(16, &I16));
    let header = Header::read(&mut Cursor::new(&file)).unwrap();
    let found: Vec<(&[u8; 4], u64, u64)> =
        header.chunks.iter().map(|c| (&c.id, c.at, c.len)).collect();
    assert_eq!(
        found,
        [
            (b"note", 20, 3),
            (b"fmt ", 32, 16),
            (b"LIST", 56, 5),
            (b"data", 70, 12),
            (b"tail", 90, 1),
        ]
    );
    let mut r = Cursor::new(&file);
    assert_eq!(header.chunk(&mut r, b"LIST", 64).unwrap(), Some(vec![7; 5]));
    assert_eq!(header.chunk(&mut r, b"LIST", 2).unwrap(), Some(vec![7; 2]));
    assert_eq!(header.chunk(&mut r, b"none", 64).unwrap(), None);
    // An odd run of samples: one channel, three 8-bit frames, then a chunk.
    let mut odd = Vec::new();
    write(&mut odd, 8_000, Sample::U8, &[[0.0f32, 0.5, -0.5]]).unwrap();
    assert_eq!(odd.len(), HEADER + 4);
    odd.extend_from_slice(b"tail\x02\0\0\0ab");
    let header = Header::read(&mut Cursor::new(&odd)).unwrap();
    assert_eq!(header.frames, 3);
    assert_eq!(
        header.chunk(&mut Cursor::new(&odd), b"tail", 8).unwrap(),
        Some(b"ab".to_vec())
    );
}

/// A `data` chunk that declares more than the file holds (a size never
/// filled in, or a file cut short) is as long as the file: whole frames
/// only.
#[test]
fn a_data_size_past_the_files_end_is_bounded_by_it() {
    let plain = riff(&[(b"fmt ", format(1, 16, 2)), (b"data", integers(2, &I16))]);
    // Offset 40 is the data size.
    for size in [u32::MAX, 13, 4000] {
        let mut file = plain.clone();
        file[40..44].copy_from_slice(&size.to_le_bytes());
        assert_eq!(samples(&file).unwrap(), scaled(16, &I16), "size {size}");
    }
    // Cut short in the middle of the third frame: two whole frames.
    assert_eq!(
        samples(&plain[..HEADER + 10]).unwrap(),
        scaled(16, &I16[..4])
    );
    // An open header (no length yet) over samples.
    let stereo = Format {
        rate: 44_100,
        channels: 2,
        sample: Sample::I16,
    };
    let mut open = stereo.header(None).unwrap().to_vec();
    open.extend_from_slice(&integers(2, &I16));
    assert_eq!(samples(&open).unwrap(), scaled(16, &I16));
    // A size that is right is believed: what follows is not samples.
    let mut followed = plain.clone();
    followed[40..44].copy_from_slice(&8u32.to_le_bytes());
    assert_eq!(samples(&followed).unwrap(), scaled(16, &I16[..4]));
}

/// Chunks the reader does not know may come first, and the format may
/// follow the samples.
#[test]
fn unknown_chunks_may_come_before_the_format() {
    let file = riff(&[
        (b"JUNK", vec![0; 28]),
        (b"bext", vec![3; 602]),
        (b"fmt ", format(1, 16, 2)),
        (b"data", integers(2, &I16)),
    ]);
    assert_eq!(samples(&file).unwrap(), scaled(16, &I16));
    let after = riff(&[(b"data", integers(2, &I16)), (b"fmt ", format(1, 16, 2))]);
    assert_eq!(samples(&after).unwrap(), scaled(16, &I16));
    // The first format and the first samples are the file's.
    let twice = riff(&[
        (b"fmt ", format(1, 16, 2)),
        (b"data", integers(2, &I16)),
        (b"fmt ", format(3, 32, 4)),
        (b"data", vec![0; 16]),
    ]);
    assert_eq!(samples(&twice).unwrap(), scaled(16, &I16));
    // A format chunk longer than any format (20 bytes, 18 with a size).
    for extra in [2, 4] {
        let long = [format(1, 16, 2), vec![0; extra]].concat();
        let file = riff(&[(b"fmt ", long), (b"data", integers(2, &I16))]);
        assert_eq!(samples(&file).unwrap(), scaled(16, &I16));
    }
}

/// What is not a WAV this code reads is refused, each for its reason.
#[test]
fn what_is_not_read_is_refused_for_its_reason() {
    let plain = riff(&[(b"fmt ", format(1, 16, 2)), (b"data", integers(2, &I16))]);
    let patched = |at: usize, bytes: &[u8]| {
        let mut file = plain.clone();
        file[at..at + bytes.len()].copy_from_slice(bytes);
        file
    };
    let refused = |file: &[u8]| samples(file).unwrap_err();
    assert!(matches!(refused(b""), Error::NotWav));
    assert!(matches!(refused(b"RIFF\0\0\0\0WAV"), Error::NotWav));
    assert!(matches!(refused(&patched(0, b"RF64")), Error::NotWav));
    assert!(matches!(refused(&patched(8, b"AIFF")), Error::NotWav));
    assert!(matches!(refused(&plain[..12]), Error::NoFormat));
    assert!(matches!(refused(&plain[..36]), Error::NoData));
    assert!(matches!(refused(&patched(12, b"xxxx")), Error::NoFormat));
    let short = riff(&[(b"fmt ", vec![1, 0, 2, 0]), (b"data", vec![0; 8])]);
    assert!(matches!(refused(&short), Error::NoFormat));
    assert!(matches!(refused(&patched(22, &[0, 0])), Error::NoChannels));
    for (tag, bits) in [(2u16, 16u16), (1, 0), (1, 40), (3, 16), (3, 24), (6, 8)] {
        let file = riff(&[(b"fmt ", format(tag, bits, 2)), (b"data", vec![0; 16])]);
        match refused(&file) {
            Error::Unsupported { tag: t, bits: b } => assert_eq!((t, b), (tag, bits)),
            e => panic!("tag {tag}, {bits} bits: {e:?}"),
        }
    }
    assert_eq!(
        refused(&riff(&[(b"fmt ", format(2, 4, 1)), (b"data", vec![])])).to_string(),
        "unsupported WAV sample format (tag 2, 4 bits)"
    );
}

/// A run of frames read in pieces is the whole file's, from any frame;
/// past the end is silence, fewer buffers than channels take the first
/// channels, and more are silent.
#[test]
fn frames_read_in_pieces_are_the_whole_files() {
    let channels: Vec<Vec<f32>> = (0..2)
        .map(|c| (0..1000).map(|i| (i * (c + 3)) as f32).collect())
        .collect();
    for sample in [Sample::F32, Sample::F64] {
        let mut file = Vec::new();
        write(&mut file, 44_100, sample, &channels).unwrap();
        let mut r = Cursor::new(&file);
        let header = Header::read(&mut r).unwrap();
        assert_eq!(header.seconds(), 1000.0 / 44_100.0);
        let mut scratch = Vec::new();
        let (mut a, mut b, mut c) = (vec![9.0; 300], vec![9.0; 300], vec![9.0; 300]);
        header
            .read_frames(&mut r, 850, &mut [&mut a, &mut b], &mut scratch)
            .unwrap();
        assert_eq!(a[..150], channels[0][850..]);
        assert_eq!(b[..150], channels[1][850..]);
        assert!(a[150..].iter().chain(&b[150..]).all(|x| *x == 0.0));
        header
            .read_frames(&mut r, 10, &mut [&mut a], &mut scratch)
            .unwrap();
        assert_eq!(a[..], channels[0][10..310]);
        header
            .read_frames(&mut r, 10, &mut [&mut a, &mut b, &mut c], &mut scratch)
            .unwrap();
        assert_eq!(b[..], channels[1][10..310]);
        assert!(c.iter().all(|x| *x == 0.0));
        header
            .read_frames(&mut r, 5000, &mut [&mut a], &mut scratch)
            .unwrap();
        assert!(a.iter().all(|x| *x == 0.0));
        assert_eq!(
            header.read_range(&mut r, 40, 10).unwrap(),
            [&channels[0][40..50], &channels[1][40..50]]
        );
        assert_eq!(
            header.read_range(&mut r, 995, 10).unwrap()[1],
            channels[1][995..]
        );
        assert!(header.read_range(&mut r, 5000, 10).unwrap()[0].is_empty());
    }
    // Longer than one piece of a whole-file read or write.
    let long: Vec<f32> = (0..200_000).map(|i| (i % 4001) as f32 / 4001.0).collect();
    let mut file = Vec::new();
    write(&mut file, 48_000, Sample::F32, &[&long]).unwrap();
    assert_eq!(read(&mut Cursor::new(&file)).unwrap().channels, [long]);
}

/// Channels of different lengths, none at all, and more than the header
/// counts are not written.
#[test]
fn what_a_wav_cannot_hold_is_not_written() {
    let mut file = Vec::new();
    let uneven = [vec![0.0f32; 4], vec![0.0; 3]];
    match write(&mut file, 48_000, Sample::F32, &uneven) {
        Err(Error::MismatchedChannelLengths { lengths }) => assert_eq!(lengths, [4, 3]),
        other => panic!("{other:?}"),
    }
    let none: [Vec<f32>; 0] = [];
    assert!(matches!(
        write(&mut file, 48_000, Sample::F32, &none),
        Err(Error::TooManyChannels { channels: 0 })
    ));
    let many = vec![[0.0f32; 1]; 70_000];
    assert!(matches!(
        write(&mut file, 48_000, Sample::F32, &many),
        Err(Error::TooManyChannels { channels: 70_000 })
    ));
    assert!(file.is_empty());
    // No frames at all is a file: its header.
    write(&mut file, 48_000, Sample::I24, &[[0.0f32; 0]; 2]).unwrap();
    assert_eq!(file.len(), HEADER);
    assert!(samples(&file).unwrap().is_empty());
}
