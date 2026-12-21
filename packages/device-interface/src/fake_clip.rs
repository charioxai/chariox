// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The fake camera's clip: a one-second 640x480 H.264 MP4 of one colour, written at compile time from the coded frames
//! below, so the repository tracks no recording. The frames came from
//! `ffmpeg -f lavfi -i color=c=0x3060a0:size=640x480:rate=24:duration=1 -c:v libx264 -crf 40 -flags +bitexact`
//! (x264's informational SEI dropped); the boxes around them are the minimal faststart layout: `ftyp`, then `moov` with
//! one `avc1` video track, then `mdat`.

/// The whole file.
pub(crate) const CLIP: &[u8] = &CLIP_BYTES;

const CLIP_LEN: usize = write::<4096>().1;
const CLIP_BYTES: [u8; CLIP_LEN] = write::<CLIP_LEN>().0;

const WIDTH: u16 = 640;
const HEIGHT: u16 = 480;
/// The movie's clock (milliseconds) and the track's clock (24 fps at 512 ticks a frame).
const MOVIE_TIMESCALE: u32 = 1000;
const TRACK_TIMESCALE: u32 = 12288;
const FRAME_TICKS: u32 = 512;
const DURATION_MS: u32 = 1000;
/// The sequence and picture parameter sets.
const SPS: &[u8] = &[
    0x67, 0x64, 0x00, 0x20, 0xac, 0x72, 0x04, 0x40, 0xa0, 0x3d, 0xb0, 0x11, 0x00, 0x00, 0x03, 0x00,
    0x01, 0x00, 0x00, 0x03, 0x00, 0x30, 0x0f, 0x18, 0x31, 0x84, 0x60,
];
const PPS: &[u8] = &[0x68, 0xe8, 0x43, 0x83, 0x92, 0xc8, 0xb0];
/// One coded slice per frame, in decoding order: an IDR picture, then P and B pictures.
const FRAMES: [&[u8]; 24] = [
    &[
        0x65, 0x88, 0x81, 0x00, 0x07, 0xff, 0xfd, 0xb3, 0x9b, 0xf0, 0x28, 0x5a, 0x6d, 0x4d, 0x72,
        0xdc, 0x51, 0x6f, 0xf1, 0x1e, 0xbd, 0x66, 0x3c, 0x6b, 0xcf, 0x4d, 0x97, 0xf5, 0x25, 0xb0,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x56, 0xa3, 0x03, 0xc4, 0x65, 0x87, 0x24,
        0x7b, 0xc0, 0x00, 0x00, 0x08, 0x80, 0x02, 0xe8, 0x18, 0x81, 0x16, 0x0e, 0xc0, 0xd5, 0x0f,
        0x01, 0x43, 0x1d, 0x62, 0x9c, 0x40, 0x08, 0x10, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x01, 0x6f,
    ],
    &[
        0x41, 0x9a, 0x09, 0x2d, 0x88, 0x7f, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x01, 0xe1,
    ],
    &[
        0x41, 0x9e, 0x10, 0x87, 0x10, 0xdf, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x03, 0xfd,
    ],
    &[
        0x01, 0x9e, 0x18, 0x26, 0x88, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x18, 0x46, 0x88, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x18, 0x66, 0x88, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x18, 0xad, 0x48, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x18, 0xcd, 0x48, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x18, 0xed, 0x48, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x19, 0x0d, 0x48, 0x57, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x41, 0x9a, 0x1a, 0x49, 0x35, 0x02, 0x02, 0xd1, 0x32, 0x98, 0x10, 0xdf, 0x00, 0x00, 0x03,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x07, 0x1d,
    ],
    &[
        0x41, 0x9e, 0x21, 0xa5, 0xc4, 0x37, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x03,
        0xfc,
    ],
    &[
        0x01, 0x9e, 0x29, 0x45, 0xa2, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x29, 0x65, 0xa2, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x29, 0x85, 0xa2, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x29, 0xcc, 0x92, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x29, 0xec, 0x92, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x2a, 0x0c, 0x92, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x2a, 0x2c, 0x92, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x41, 0x9a, 0x2a, 0xe9, 0xb5, 0x02, 0x02, 0xda, 0xd1, 0x32, 0x98, 0x01, 0x0a, 0xff, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x26, 0xe0,
    ],
    &[
        0x41, 0x9e, 0x32, 0x84, 0xb1, 0x0b, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x04,
        0xbc,
    ],
    &[
        0x01, 0x9e, 0x3a, 0x64, 0xa8, 0x85, 0x7f, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
    &[
        0x01, 0x9e, 0x3a, 0xac, 0xd2, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x04,
    ],
    &[
        0x01, 0x9e, 0x3a, 0xcc, 0xd2, 0x15, 0xff, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x05,
        0x05,
    ],
];
/// How far each frame's presentation is behind its decoding (B pictures reorder), in track ticks.
const PRESENTATION_DELAY: [u32; 24] = [
    1024, 5120, 2048, 0, 0, 0, 512, 512, 512, 512, 5120, 2048, 0, 0, 0, 512, 512, 512, 512, 3072,
    1024, 0, 512, 512,
];
/// The B pictures delay the first frame by two frames; the edit list starts the clip there.
const FIRST_FRAME_TICKS: u32 = 2 * FRAME_TICKS;
/// The identity transform, in 16.16 and 2.30 fixed point.
const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

/// Writes the file into the first bytes of an `N`-byte buffer and says how many it used.
const fn write<const N: usize>() -> ([u8; N], usize) {
    let mut w = Writer::<N> {
        bytes: [0; N],
        at: 0,
    };
    let frames = FRAMES.len() as u32;

    let ftyp = w.open(b"ftyp");
    w.put(b"isom");
    w.u32(0x200);
    w.put(b"isomiso2avc1mp41");
    w.close(ftyp);

    let moov = w.open(b"moov");
    let mvhd = w.full(b"mvhd", 0);
    w.u32(0); // created
    w.u32(0); // modified
    w.u32(MOVIE_TIMESCALE);
    w.u32(DURATION_MS);
    w.u32(0x10000); // rate 1.0
    w.u16(0x100); // volume 1.0
    w.zeros(10);
    w.matrix();
    w.zeros(24);
    w.u32(2); // next track id
    w.close(mvhd);

    let trak = w.open(b"trak");
    let tkhd = w.full(b"tkhd", 3); // enabled, in the movie
    w.u32(0);
    w.u32(0);
    w.u32(1); // track id
    w.u32(0);
    w.u32(DURATION_MS);
    w.zeros(8);
    w.zeros(8); // layer, alternate group, volume, reserved
    w.matrix();
    w.u32((WIDTH as u32) << 16);
    w.u32((HEIGHT as u32) << 16);
    w.close(tkhd);

    let edts = w.open(b"edts");
    let elst = w.full(b"elst", 0);
    w.u32(1);
    w.u32(DURATION_MS);
    w.u32(FIRST_FRAME_TICKS);
    w.u32(0x10000);
    w.close(elst);
    w.close(edts);

    let mdia = w.open(b"mdia");
    let mdhd = w.full(b"mdhd", 0);
    w.u32(0);
    w.u32(0);
    w.u32(TRACK_TIMESCALE);
    w.u32(frames * FRAME_TICKS);
    w.u16(0x55c4); // "und"
    w.u16(0);
    w.close(mdhd);
    let hdlr = w.full(b"hdlr", 0);
    w.u32(0);
    w.put(b"vide");
    w.zeros(12);
    w.put(b"VideoHandler\0");
    w.close(hdlr);

    let minf = w.open(b"minf");
    let vmhd = w.full(b"vmhd", 1);
    w.zeros(8);
    w.close(vmhd);
    let dinf = w.open(b"dinf");
    let dref = w.full(b"dref", 0);
    w.u32(1);
    let url = w.full(b"url ", 1); // the data is in this file
    w.close(url);
    w.close(dref);
    w.close(dinf);

    let stbl = w.open(b"stbl");
    let stsd = w.full(b"stsd", 0);
    w.u32(1);
    let avc1 = w.open(b"avc1");
    w.zeros(6);
    w.u16(1); // data reference
    w.zeros(16);
    w.u16(WIDTH);
    w.u16(HEIGHT);
    w.u32(0x48_0000); // 72 dpi
    w.u32(0x48_0000);
    w.u32(0);
    w.u16(1); // one frame per sample
    w.zeros(32); // no compressor name
    w.u16(0x18); // colour, no alpha
    w.u16(0xffff);
    let avcc = w.open(b"avcC");
    w.u8(1);
    w.u8(SPS[1]); // profile, compatibility and level, as the SPS says
    w.u8(SPS[2]);
    w.u8(SPS[3]);
    w.u8(0xff); // four-byte NAL lengths
    w.u8(0xe1); // one SPS
    w.u16(SPS.len() as u16);
    w.put(SPS);
    w.u8(1); // one PPS
    w.u16(PPS.len() as u16);
    w.put(PPS);
    w.put(&[0xfd, 0xf8, 0xf8, 0]); // High profile: 4:2:0, 8-bit, no SPS extensions
    w.close(avcc);
    w.close(avc1);
    w.close(stsd);

    let stts = w.full(b"stts", 0);
    w.u32(1);
    w.u32(frames);
    w.u32(FRAME_TICKS);
    w.close(stts);
    let stss = w.full(b"stss", 0);
    w.u32(1);
    w.u32(1); // the first frame is the only key frame
    w.close(stss);
    let ctts = w.full(b"ctts", 0);
    w.u32(frames);
    let mut i = 0;
    while i < PRESENTATION_DELAY.len() {
        w.u32(1);
        w.u32(PRESENTATION_DELAY[i]);
        i += 1;
    }
    w.close(ctts);
    let stsc = w.full(b"stsc", 0);
    w.u32(1);
    w.u32(1); // from the first chunk
    w.u32(frames); // every frame in one chunk
    w.u32(1);
    w.close(stsc);
    let stsz = w.full(b"stsz", 0);
    w.u32(0);
    w.u32(frames);
    let mut i = 0;
    while i < FRAMES.len() {
        w.u32(4 + FRAMES[i].len() as u32);
        i += 1;
    }
    w.close(stsz);
    let stco = w.full(b"stco", 0);
    w.u32(1);
    let chunk_offset = w.at;
    w.u32(0); // filled in once mdat is placed
    w.close(stco);
    w.close(stbl);
    w.close(minf);
    w.close(mdia);
    w.close(trak);
    w.close(moov);

    let mdat = w.open(b"mdat");
    w.set(chunk_offset, w.at as u32);
    let mut i = 0;
    while i < FRAMES.len() {
        w.u32(FRAMES[i].len() as u32);
        w.put(FRAMES[i]);
        i += 1;
    }
    w.close(mdat);
    (w.bytes, w.at)
}

/// Big-endian MP4 boxes into a fixed buffer, usable at compile time.
struct Writer<const N: usize> {
    bytes: [u8; N],
    at: usize,
}

impl<const N: usize> Writer<N> {
    const fn u8(&mut self, value: u8) {
        self.bytes[self.at] = value;
        self.at += 1;
    }

    const fn put(&mut self, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            self.u8(bytes[i]);
            i += 1;
        }
    }

    const fn u16(&mut self, value: u16) {
        self.put(&value.to_be_bytes());
    }

    const fn u32(&mut self, value: u32) {
        self.put(&value.to_be_bytes());
    }

    const fn zeros(&mut self, count: usize) {
        let mut i = 0;
        while i < count {
            self.u8(0);
            i += 1;
        }
    }

    const fn matrix(&mut self) {
        let mut i = 0;
        while i < MATRIX.len() {
            self.u32(MATRIX[i]);
            i += 1;
        }
    }

    /// Overwrites four bytes already written.
    const fn set(&mut self, at: usize, value: u32) {
        let bytes = value.to_be_bytes();
        let mut i = 0;
        while i < 4 {
            self.bytes[at + i] = bytes[i];
            i += 1;
        }
    }

    /// Starts a box; its size is filled in by `close`.
    const fn open(&mut self, kind: &[u8; 4]) -> usize {
        let start = self.at;
        self.u32(0);
        self.put(kind);
        start
    }

    /// Starts a full box: a box with a version (always 0 here) and flags.
    const fn full(&mut self, kind: &[u8; 4], flags: u32) -> usize {
        let start = self.open(kind);
        self.u32(flags);
        start
    }

    const fn close(&mut self, start: usize) {
        self.set(start, (self.at - start) as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    /// Where the first box of a kind starts, searching the whole file (box kinds do not occur in the frames).
    fn find(kind: &[u8; 4]) -> usize {
        CLIP.windows(4).position(|window| window == kind).unwrap() - 4
    }

    #[test]
    fn the_sample_table_covers_mdat_with_one_length_prefixed_slice_per_frame() {
        let mdat = find(b"mdat");
        assert_eq!(
            mdat + u32_at(CLIP, mdat) as usize,
            CLIP.len(),
            "mdat ends the file"
        );
        // stco: size, kind, version/flags, entry count, then the one chunk's offset.
        assert_eq!(u32_at(CLIP, find(b"stco") + 16) as usize, mdat + 8);
        let stsz = find(b"stsz");
        assert_eq!(u32_at(CLIP, stsz + 16) as usize, FRAMES.len());
        let mut at = mdat + 8;
        for (index, frame) in FRAMES.iter().enumerate() {
            let size = u32_at(CLIP, stsz + 20 + 4 * index) as usize;
            assert_eq!(u32_at(CLIP, at) as usize + 4, size);
            assert_eq!(&CLIP[at + 4..at + size], *frame);
            // NAL unit type: 5 is an IDR slice, 1 any other slice.
            assert_eq!(CLIP[at + 4] & 0x1f, if index == 0 { 5 } else { 1 });
            at += size;
        }
        assert_eq!(at, CLIP.len());
        assert_eq!(PRESENTATION_DELAY.len(), FRAMES.len());
        // stts: one run of every frame at one frame's ticks; mdhd's duration is the same.
        let stts = find(b"stts");
        assert_eq!(
            u32_at(CLIP, stts + 16) * u32_at(CLIP, stts + 20),
            TRACK_TIMESCALE
        );
    }

    #[test]
    fn avcc_carries_the_parameter_sets() {
        let avcc = find(b"avcC") + 8;
        assert_eq!(CLIP[avcc], 1);
        assert_eq!(&CLIP[avcc + 1..avcc + 4], &SPS[1..4]);
        let sps_len = usize::from(u16::from_be_bytes([CLIP[avcc + 6], CLIP[avcc + 7]]));
        assert_eq!(&CLIP[avcc + 8..avcc + 8 + sps_len], SPS);
        let pps_at = avcc + 8 + sps_len + 3;
        assert_eq!(&CLIP[pps_at..pps_at + PPS.len()], PPS);
    }
}
