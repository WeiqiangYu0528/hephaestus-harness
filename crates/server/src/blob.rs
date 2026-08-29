//! The content address and the header reader for pasted images
//! (docs/design/protocol-amendments-gui.md §2.4,
//! docs/plans/protocol-amendments-gui-plan.md Task 13).
//!
//! Two small, deliberately narrow responsibilities, both upstream of the `blobs` table
//! (Task 12) and the `blob/put`/`blob/get` wire methods (Task 15):
//!
//! - [`probe`] reads just enough of an image's own header to answer three questions — what
//!   kind of image is this, and how wide and tall — for the four formats both provider
//!   dialects accept. It never decodes a pixel, and it is why a client's `mime`/`width`/
//!   `height` claims never reach the closed surface (Ruling B4): the server measures them
//!   itself, from bytes it already has, and refuses a format it cannot read.
//! - [`content_address`] is the ONLY place in the workspace that hashes a blob
//!   (events-crate.md §2.2's `BlobHash` doc comment): the invariant "these bytes hash to this
//!   name" is enforced exactly once, here, by the only component holding both the bytes and a
//!   hasher.
//!
//! Both functions are pure and total over `&[u8]`: no IO, no panics, and bounded work
//! regardless of what the bytes claim about themselves. Treat every byte as attacker-supplied,
//! because it is — this is the first hostile-input *parser* added to `server` since
//! `transport.rs`'s NDJSON reader. `gateway` is the workspace's closest precedent for the
//! discipline that earns (gateway-crate.md §1.2): "every parse ... is over `&[u8]` or `&str`
//! with std's own bounds," `unsafe` never reached for even though it would avoid a bounds
//! check.
//!
//! **`base64` is not used anywhere in this file, or anywhere else in `server`, yet.** Task 13
//! added it to `crates/server/Cargo.toml` alongside `sha2` in one commit (Global Constraint 14)
//! because spec §2.4's dependency table names both together, but only `sha2` has a caller so
//! far, here in [`content_address`]. `base64` backs `blob/put`/`blob/get`'s wire encoding,
//! which is Task 15's. An unused-but-declared dependency is not something `cargo clippy` or
//! `scripts/check_boundaries.py` flags, so this is silent rather than enforced until Task 15
//! gives it a caller.

use hephaestus_events::BlobHash;
use sha2::{Digest, Sha256};

/// The largest image `blob/put` accepts, DECODED. PROVENANCE: openclaw's Control UI enforces a
/// 12 MiB source limit on artifact downloads before decoding
/// (openclaw/docs/gateway/clients.md:178). Rejected: no limit — the reader thread's
/// `read_until(b'\n', &mut buf)` (transport.rs:159) grows an unbounded `Vec`, so an unbounded
/// blob is an unbounded allocation reachable from one line of input.
///
/// **Not yet enforced.** Nothing in this crate checks a decoded blob's length against this
/// constant today — [`probe`] reads only the header bytes each format needs and never refuses
/// based on the whole slice's length, so a blob larger than this happily probes `Ok`. The check
/// belongs to `blob/put` (protocol-amendments-gui-plan.md Task 15), which sees the decoded
/// length before anything is stored; it is not `probe`'s job, because `probe`'s contract is
/// "read the header," not "enforce a policy."
pub const MAX_BLOB_BYTES: usize = 12 * 1024 * 1024;

/// Bound on how many bytes of a candidate JPEG [`probe`] will examine hunting for its
/// SOF0/1/2 marker, independent of `MAX_BLOB_BYTES` or the file's actual length. JPEG segment
/// lengths are attacker-controlled 16-bit fields chained end to end (a real APPn/ICC-profile
/// preamble can run to tens of kilobytes across several segments), so scanning the whole file
/// would make one `probe` call's cost scale with the file rather than with the small, bounded
/// number of metadata segments every real encoder emits before the frame header.
/// `probe_jpeg` truncates its working slice to this length up front, so every bounds-checked
/// read and every loop step in it is provably confined to this many bytes no matter what any
/// length field inside the file claims — see that function's own doc comment for the
/// termination argument in full.
const JPEG_PROBE_SCAN_LIMIT: usize = 1024 * 1024;

const MIME_PNG: &str = "image/png";
const MIME_JPEG: &str = "image/jpeg";
const MIME_GIF: &str = "image/gif";
const MIME_WEBP: &str = "image/webp";

/// What [`probe`] measures directly from an image's own bytes — the three facts a client's
/// `ContentBlock::Image` later echoes back (Ruling B4). Deliberately has no `size` field: that
/// is `bytes.len()`, which every caller already has without asking this type for it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMeta {
    /// The media type to tell a provider, e.g. `"image/png"` — one of exactly four values,
    /// one per format `probe` recognises.
    pub mime: String,
    /// Pixel width, read from the format's own header.
    pub width: u32,
    /// Pixel height, read from the format's own header.
    pub height: u32,
}

/// Why [`probe`] would not measure an image from a byte slice. One variant on purpose: spec
/// §2.4's refusal table gives an unrecognised signature, a header truncated before its
/// dimensions, and a header that parses but claims a nonsensical dimension (zero width or
/// height) the SAME wire answer — `-32602 BadFrame { detail: "unsupported image format" }`
/// (Task 15) — because none of the three is a partial success worth distinguishing to a
/// caller that only stores the bytes or refuses them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobError;

impl std::fmt::Display for BlobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported image format")
    }
}

impl std::error::Error for BlobError {}

/// Reads an image's own header and returns what it says about itself — never what a caller
/// claims about it (Ruling B4). Recognises exactly four formats, matching the two provider
/// dialects both accept: PNG (`IHDR`), JPEG (`SOF0`/`SOF1`/`SOF2`), GIF (the logical screen
/// descriptor), and WebP (`VP8X`, `VP8 `, or `VP8L`). Anything else — an unknown signature, a
/// header truncated before its dimensions, or a recognised header claiming a zero width or
/// height — is [`BlobError`], the same answer for all three (see that type's doc comment).
///
/// Bounded and total for any input, including empty, truncated, and adversarially crafted
/// slices: every multi-byte read here is bounds-checked against the actual slice length
/// rather than trusting a length field found inside the bytes, and the one format with a scan
/// (`probe_jpeg`) caps how far it looks independent of the input's size
/// (`JPEG_PROBE_SCAN_LIMIT`). Nothing in this module panics, and nothing loops without a
/// bound that does not depend on the input parsing the way an honest file would.
pub fn probe(bytes: &[u8]) -> Result<BlobMeta, BlobError> {
    let meta = probe_png(bytes)
        .or_else(|| probe_gif(bytes))
        .or_else(|| probe_jpeg(bytes))
        .or_else(|| probe_webp(bytes))
        .ok_or(BlobError)?;

    // A recognised header that claims zero in either dimension is not a partial success: it
    // is exactly the case Ruling B4 exists to prevent, an unverified value that would
    // otherwise sit in an append-only log asserting a false fact forever. Checked once, here,
    // for all four formats, rather than duplicated in each `probe_*`.
    if meta.width == 0 || meta.height == 0 {
        return Err(BlobError);
    }

    Ok(meta)
}

/// Reads `N` bytes at `at`, or `None` if they are not all present in `bytes` — the one
/// bounds-checking primitive every `probe_*` function below is built from.
/// `at.checked_add(N)` refuses to wrap even if `at` were ever astronomically large (it never
/// is in practice: every offset in this file is either a small constant or itself the result
/// of an earlier `checked_add`), and `.get(range)` is what actually declines to read past the
/// end of `bytes`. The two together mean nothing in this file can slice or index out of
/// range, on any input.
fn read_bytes<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    let end = at.checked_add(N)?;
    bytes.get(at..end)?.try_into().ok()
}

fn read_u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    read_bytes::<2>(bytes, at).map(u16::from_be_bytes)
}

fn read_u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    read_bytes::<4>(bytes, at).map(u32::from_be_bytes)
}

fn read_u16_le(bytes: &[u8], at: usize) -> Option<u16> {
    read_bytes::<2>(bytes, at).map(u16::from_le_bytes)
}

fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    read_bytes::<4>(bytes, at).map(u32::from_le_bytes)
}

/// WebP's `VP8X`/`VP8L` chunks pack a dimension into 3 bytes, little-endian — narrower than
/// any integer type has a `from_le_bytes` for, so this one is spelled out by hand.
fn read_u24_le(bytes: &[u8], at: usize) -> Option<u32> {
    let [a, b, c] = read_bytes::<3>(bytes, at)?;
    Some(u32::from(a) | (u32::from(b) << 8) | (u32::from(c) << 16))
}

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// PNG: an 8-byte signature, then a first chunk the format spec mandates is `IHDR`, exactly
/// 13 bytes of data (width, height, then five more fields this reader does not need). The
/// IHDR chunk's CRC (the 4 bytes after its data) is never checked: a CRC guards against
/// bit-rot, not against a crafted file — an attacker can always compute a correct CRC for
/// whatever dimensions they choose, so verifying it would not change what this function must
/// already assume about a hostile input.
fn probe_png(bytes: &[u8]) -> Option<BlobMeta> {
    if bytes.get(0..8) != Some(&PNG_SIGNATURE[..]) {
        return None;
    }
    // IHDR is ALWAYS exactly 13 bytes — nothing about the format allows otherwise — so a
    // length field claiming anything else is a signal this reader chooses not to trust.
    if read_u32_be(bytes, 8) != Some(13) {
        return None;
    }
    if bytes.get(12..16) != Some(b"IHDR".as_slice()) {
        return None;
    }
    let width = read_u32_be(bytes, 16)?;
    let height = read_u32_be(bytes, 20)?;
    Some(BlobMeta {
        mime: MIME_PNG.to_string(),
        width,
        height,
    })
}

/// GIF: a 6-byte signature (`GIF87a` or `GIF89a`), then the logical screen descriptor's width
/// and height — 2 bytes each, LITTLE-endian (GIF is the one format of the four whose
/// container is not big-endian throughout).
fn probe_gif(bytes: &[u8]) -> Option<BlobMeta> {
    let signature = bytes.get(0..6)?;
    if signature != b"GIF87a".as_slice() && signature != b"GIF89a".as_slice() {
        return None;
    }
    let width = read_u16_le(bytes, 6)?;
    let height = read_u16_le(bytes, 8)?;
    Some(BlobMeta {
        mime: MIME_GIF.to_string(),
        width: u32::from(width),
        height: u32::from(height),
    })
}

/// JPEG: SOI (`FF D8`), then a chain of marker segments — APPn metadata, quantization and
/// Huffman tables, restart markers, and eventually SOF0/1/2 (baseline and progressive; the
/// other SOFn variants are not in either provider dialect's accepted set and are treated as
/// unrecognised) — each carrying its own big-endian length. Real encoders put a handful of
/// metadata segments before the frame header rather than SOF0 first: confirmed during
/// development against a real Pillow/libjpeg-encoded JPEG, whose SOF0 sat behind one APP0
/// (JFIF) and two DQT segments.
///
/// Bounded, and provably so: `scan` truncates the working slice to `JPEG_PROBE_SCAN_LIMIT`
/// bytes up front, so nothing below can examine more of the input than that, regardless of
/// what any length field inside the file claims. Within `scan`, every path through the loop
/// either returns or strictly increases `pos`: the fill-byte loop consumes exactly one `0xFF`
/// per step (and returns `None` rather than spin once it runs off the end of `scan`), a
/// standalone marker (TEM, RSTn) consumes its 2 bytes before the outer loop continues, and a
/// length-bearing segment is skipped forward only when its declared length is at least 2 —
/// refused otherwise, since a length of 0 or 1 could not otherwise guarantee `pos` advances
/// past the segment's own length field, which is the one way this loop could fail to
/// terminate. `pos` is therefore bounded above by `scan.len()` and strictly increasing on
/// every iteration that does not return, which is what makes this loop terminate for every
/// input rather than merely most of them.
fn probe_jpeg(bytes: &[u8]) -> Option<BlobMeta> {
    if bytes.get(0..2) != Some(&[0xFF, 0xD8][..]) {
        return None;
    }
    let scan = &bytes[..bytes.len().min(JPEG_PROBE_SCAN_LIMIT)];
    let mut pos: usize = 2;

    loop {
        if scan.get(pos) != Some(&0xFFu8) {
            return None; // expected a marker; found something else, or ran out of bytes
        }
        pos += 1;

        // Skip `0xFF` fill bytes, which may legally precede a marker's code byte.
        let code = loop {
            match scan.get(pos) {
                Some(&0xFF) => pos += 1,
                Some(&b) => break b,
                None => return None,
            }
        };
        pos += 1;

        match code {
            // TEM and the eight restart markers carry no length field at all.
            0x01 | 0xD0..=0xD7 => continue,
            // EOI with no SOF yet found, or SOS (entropy-coded scan data follows, which is
            // not shaped like marker segments and must never be parsed as though it were):
            // refuse rather than misread either as a length-prefixed segment.
            0xD9 | 0xDA => return None,
            _ => {}
        }

        let seg_len = usize::from(read_u16_be(scan, pos)?);
        if seg_len < 2 {
            return None; // the length field must at least cover itself
        }

        if matches!(code, 0xC0..=0xC2) {
            // SOF0/1/2 payload: precision (1 byte), height (BE u16), width (BE u16), ...
            let height = read_u16_be(scan, pos.checked_add(3)?)?;
            let width = read_u16_be(scan, pos.checked_add(5)?)?;
            return Some(BlobMeta {
                mime: MIME_JPEG.to_string(),
                width: u32::from(width),
                height: u32::from(height),
            });
        }

        pos = pos.checked_add(seg_len)?;
    }
}

/// WebP: a 12-byte RIFF/WEBP container header, then one of three chunk shapes for the actual
/// dimensions — dispatched on the first chunk's 4-byte FourCC.
fn probe_webp(bytes: &[u8]) -> Option<BlobMeta> {
    if bytes.get(0..4) != Some(b"RIFF".as_slice()) {
        return None;
    }
    // bytes[4..8] is the RIFF chunk size; probe() does not need it, and does not trust it for
    // anything below — every offset past this point is either a fixed constant or
    // independently bounds-checked.
    if bytes.get(8..12) != Some(b"WEBP".as_slice()) {
        return None;
    }
    match bytes.get(12..16) {
        Some(b"VP8X") => probe_webp_vp8x(bytes),
        Some(b"VP8 ") => probe_webp_vp8(bytes),
        Some(b"VP8L") => probe_webp_vp8l(bytes),
        _ => None,
    }
}

/// Extended format: chunk data is flags(1) + reserved(3) + width-minus-one(3, LE) +
/// height-minus-one(3, LE), starting right after the 12-byte container header and the 8-byte
/// `VP8X`/chunk-size pair, i.e. at offset 20 — so width-minus-one is at 24 and height-minus-one
/// at 27. Verified against a real `libwebp`-encoded file during development (an asymmetric
/// 5x3 canvas with an alpha channel, so a width/height swap could not hide): the flags byte
/// there was `0x10` (alpha present) and width-minus-one/height-minus-one decoded to 4 and 2.
fn probe_webp_vp8x(bytes: &[u8]) -> Option<BlobMeta> {
    let width_minus_one = read_u24_le(bytes, 24)?;
    let height_minus_one = read_u24_le(bytes, 27)?;
    Some(BlobMeta {
        mime: MIME_WEBP.to_string(),
        width: width_minus_one.checked_add(1)?,
        height: height_minus_one.checked_add(1)?,
    })
}

/// Lossy: chunk data is a raw VP8 key-frame bitstream. The first 3 bytes are an opaque frame
/// tag this reader does not need to decode; the next 3 must be the fixed start code
/// `9D 01 2A`, confirming this really is a key frame (an inter frame carries no dimensions
/// and is not a shape `probe` needs to handle — an image blob is one still frame); the width
/// and height follow directly, 14 bits each of a little-endian `u16`, encoded AS-IS rather
/// than minus one — confirmed against a real `libwebp`-encoded 5x3 lossy file during
/// development, where the raw stored value was 5 and 3, not 4 and 2.
fn probe_webp_vp8(bytes: &[u8]) -> Option<BlobMeta> {
    if bytes.get(23..26) != Some(b"\x9d\x01\x2a".as_slice()) {
        return None;
    }
    let width = read_u16_le(bytes, 26)?;
    let height = read_u16_le(bytes, 28)?;
    Some(BlobMeta {
        mime: MIME_WEBP.to_string(),
        width: u32::from(width & 0x3FFF),
        height: u32::from(height & 0x3FFF),
    })
}

/// Lossless: chunk data is a signature byte (`0x2F`) then a packed little-endian `u32`:
/// 14 bits width-minus-one, 14 bits height-minus-one, then an alpha flag and a version this
/// reader does not need. Minus-one encoded, like `VP8X` and unlike bare `VP8` — confirmed
/// against a real `libwebp`-encoded 5x3 lossless file during development, where the packed
/// value decoded to width-minus-one 4 and height-minus-one 2.
fn probe_webp_vp8l(bytes: &[u8]) -> Option<BlobMeta> {
    if bytes.get(20) != Some(&0x2F) {
        return None;
    }
    let bits = read_u32_le(bytes, 21)?;
    let width_minus_one = bits & 0x3FFF;
    let height_minus_one = (bits >> 14) & 0x3FFF;
    Some(BlobMeta {
        mime: MIME_WEBP.to_string(),
        width: width_minus_one.checked_add(1)?,
        height: height_minus_one.checked_add(1)?,
    })
}

/// The content address of `bytes`: lowercase hex SHA-256. The ONLY place in the workspace
/// that hashes a blob (events-crate.md §2.2's `BlobHash` doc comment) — the invariant "these
/// bytes hash to this name" is enforced exactly once, here, by the only component holding
/// both the bytes and a hasher. `{digest:x}` always lower-cases, which is what keeps a
/// `BlobHash("ABCD")` from ever arising out of this function and silently defeating dedup
/// against a `BlobHash("abcd")` minted the same way from the same bytes (a prior review's
/// finding: `BlobHash` itself does not normalise, on purpose, so this function is the one
/// place that guarantee has to hold).
pub fn content_address(bytes: &[u8]) -> BlobHash {
    let digest = Sha256::digest(bytes);
    BlobHash::new(format!("{digest:x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures below are hand-built 1x1 (or 1-chunk-minimal) images, generated with a Python
    // script during development (zlib for PNG's IDAT, hand-packed struct fields for the
    // others) rather than hand-transcribed, and cross-checked byte-by-byte against this
    // module's own offset arithmetic before being pasted in. `PNG_1X1` is additionally a
    // fully valid, standards-conformant 1x1 grayscale PNG (real IDAT, real CRCs) even though
    // `probe_png` itself only ever reads its first 29 bytes.

    /// 67 bytes.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x3a,
        0x7e, 0x9b, 0x55, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60,
        0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0xe5, 0x27, 0xde, 0xfc, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Same as `PNG_1X1` but IHDR's width field is zero — everything else, including the
    /// CRCs, recomputed to match so this is a structurally valid PNG with a nonsensical
    /// dimension, not merely corrupt.
    const PNG_ZERO_WIDTH: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0xd5,
        0xbc, 0xf0, 0x6b, 0x00, 0x00, 0x00, 0x08, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x03, 0x00,
        0x00, 0x00, 0x00, 0x01, 0x6f, 0xdd, 0xc9, 0x91, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
        0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// The first 18 bytes of `PNG_1X1` (a `&[u8]` range-index is not yet const-stable, so
    /// this is spelled out rather than sliced from it): signature, IHDR's length and type,
    /// then 2 bytes into the 13-byte IHDR data — cut off before the width field is even
    /// complete.
    const PNG_TRUNCATED_MID_IHDR: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00,
    ];

    /// 14 bytes: `GIF89a` + a 1x1 logical screen descriptor + trailer.
    const GIF_1X1: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x3b,
    ];

    /// Same as `GIF_1X1` but with the older `GIF87a` signature — both are valid.
    const GIF87A_1X1: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x37, 0x61, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x3b,
    ];

    /// 33 bytes: SOI, an APP0 (JFIF) segment, then SOF0 declaring 1x1 — the APP0 segment is
    /// there deliberately, so this fixture exercises `probe_jpeg`'s segment-skip loop rather
    /// than finding SOF0 immediately after SOI.
    const JPEG_1X1: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01,
        0x01, 0x11, 0x00,
    ];

    /// 30 bytes: RIFF/WEBP + a `VP8X` chunk declaring a 1x1 canvas.
    const WEBP_VP8X_1X1: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x16, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    /// 30 bytes: RIFF/WEBP + a `VP8 ` (lossy) chunk whose key-frame header declares 1x1.
    const WEBP_VP8_1X1: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x16, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x9d, 0x01, 0x2a, 0x01, 0x00, 0x01, 0x00,
    ];

    /// 26 bytes: RIFF/WEBP + a `VP8L` (lossless) chunk whose packed header declares 1x1.
    const WEBP_VP8L_1X1: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x12, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x05, 0x00, 0x00, 0x00, 0x2f, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn probe_reads_png_jpeg_gif_and_webp_dimensions() {
        assert_eq!(
            probe(PNG_1X1).unwrap(),
            BlobMeta {
                mime: "image/png".to_string(),
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            probe(JPEG_1X1).unwrap(),
            BlobMeta {
                mime: "image/jpeg".to_string(),
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            probe(GIF_1X1).unwrap(),
            BlobMeta {
                mime: "image/gif".to_string(),
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            probe(GIF87A_1X1).unwrap(),
            BlobMeta {
                mime: "image/gif".to_string(),
                width: 1,
                height: 1
            }
        );
        // WebP's three sub-chunk forms, all declaring the same 1x1 canvas.
        assert_eq!(
            probe(WEBP_VP8X_1X1).unwrap(),
            BlobMeta {
                mime: "image/webp".to_string(),
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            probe(WEBP_VP8_1X1).unwrap(),
            BlobMeta {
                mime: "image/webp".to_string(),
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            probe(WEBP_VP8L_1X1).unwrap(),
            BlobMeta {
                mime: "image/webp".to_string(),
                width: 1,
                height: 1
            }
        );
    }

    #[test]
    fn probe_refuses_bytes_it_does_not_recognise() {
        assert_eq!(probe(PNG_TRUNCATED_MID_IHDR), Err(BlobError));
        let text: &[u8] =
            b"This is a plain text file, not an image, and probe() must say so without panicking.";
        assert_eq!(probe(text), Err(BlobError));
        assert_eq!(probe(&[]), Err(BlobError));
    }

    #[test]
    fn probe_refuses_a_png_whose_header_claims_dimensions_the_file_cannot_have() {
        assert_eq!(probe(PNG_ZERO_WIDTH), Err(BlobError));
    }

    #[test]
    fn content_address_is_lowercase_hex_sha256() {
        // FIPS 180-4 / RFC 6234's canonical SHA-256 test vector, SHA256("abc") ==
        // ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad — independently
        // confirmed against Python's stdlib `hashlib` (a different implementation from the
        // `sha2` crate under test here) rather than trusting hand-transcription of the
        // published hex string:
        //   python3 -c "import hashlib; print(hashlib.sha256(b'abc').hexdigest())"
        let expected =
            BlobHash::new("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(content_address(b"abc"), expected);
    }

    #[test]
    fn the_same_bytes_always_address_the_same() {
        let bytes = b"identical input, hashed twice, must address identically";
        assert_eq!(content_address(bytes), content_address(bytes));
    }

    #[test]
    fn one_flipped_bit_changes_the_address() {
        let mut bytes = b"a stand-in for a screenshot's worth of bytes".to_vec();
        let original = content_address(&bytes);
        bytes[0] ^= 0x01; // flip the low bit of the first byte
        let flipped = content_address(&bytes);
        assert_ne!(original, flipped);
    }

    /// Every fixture above that `probe` is meant to recognise — the corpus the fuzz test below
    /// mutates. `PNG_ZERO_WIDTH` is included even though it is already known-invalid: it is
    /// still a distinct, structurally rich byte pattern worth truncating and bit-flipping.
    const ALL_FIXTURES: &[&[u8]] = &[
        PNG_1X1,
        PNG_ZERO_WIDTH,
        GIF_1X1,
        GIF87A_1X1,
        JPEG_1X1,
        WEBP_VP8X_1X1,
        WEBP_VP8_1X1,
        WEBP_VP8L_1X1,
    ];

    /// Deterministic xorshift64* — no external `rand` dependency. Constraint 14 authorizes
    /// exactly two new external crates for `server` (`sha2`, `base64`); a third, for
    /// test-only randomness, is not one of them, and a hand-rolled 6-line generator is not
    /// the kind of thing that constraint exists to keep out (unlike a hash or a codec, wrong
    /// randomness has no correctness consequence here). Determinism is also the more useful
    /// property for this test specifically: a failure reproduces from the source alone, with
    /// no seed to hunt down and no flake to chase on a re-run.
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn next_byte(&mut self) -> u8 {
            (self.next_u64() & 0xff) as u8
        }

        /// A length in `0..=max`. Test-only, and every call site below passes a small
        /// hardcoded `max`, so `max + 1` cannot overflow.
        fn next_len(&mut self, max: usize) -> usize {
            (self.next_u64() as usize) % (max + 1)
        }
    }

    /// Fuzzes `probe` over several hundred thousand mutated and random inputs and asserts only
    /// one thing, throughout: that every call returns rather than panicking. "Never hangs" is
    /// not something a test with a finite budget can prove by running — it is guaranteed
    /// structurally instead (see `probe_jpeg`'s own doc comment for the termination argument;
    /// PNG/GIF/WebP do no scanning at all, only fixed-offset bounds-checked reads), and this
    /// test's fast, bounded completion is consistent with, though not a substitute for, that
    /// argument.
    ///
    /// Five categories, three named directly in this task's brief (truncation, random bytes,
    /// length fields forced to extreme values) and two added because they were cheap and
    /// caught the kind of mistake the other three would not (bit flips; random bytes behind a
    /// real signature).
    #[test]
    fn probe_never_panics_across_hundreds_of_thousands_of_mutations() {
        let mut calls = 0usize;

        // 1. Every truncation of every valid fixture, at every offset from 0 to the full
        //    length — the shape of input a connection dying mid-blob would actually produce.
        for fixture in ALL_FIXTURES {
            for cut in 0..=fixture.len() {
                let _ = probe(&fixture[..cut]);
                calls += 1;
            }
        }

        // 2. Every single-bit flip of every valid fixture. Not named in the brief; added
        //    because it perturbs exactly one bit of an otherwise-correct header, which a
        //    uniform-random sweep essentially never produces on its own.
        for fixture in ALL_FIXTURES {
            for byte_index in 0..fixture.len() {
                for bit in 0..8u8 {
                    let mut mutated = fixture.to_vec();
                    mutated[byte_index] ^= 1 << bit;
                    let _ = probe(&mutated);
                    calls += 1;
                }
            }
        }

        // 3. Length-shaped fields forced to 0, 1, u16::MAX/u32::MAX, and two arbitrary
        //    mid-range values, at every 2- and 4-byte window in each fixture's first 40
        //    bytes, in both byte orders. This sweeps every real length field named in the
        //    brief (PNG's IHDR length, JPEG's segment lengths, WebP's RIFF/chunk sizes)
        //    without having to hardcode each one's exact offset, and covers "an extreme value
        //    written somewhere that is NOT a length field" for free.
        let extremes_16: [u16; 5] = [0, 1, u16::MAX, u16::MAX - 1, 0x1234];
        let extremes_32: [u32; 5] = [0, 1, u32::MAX, u32::MAX - 1, 0x1234_5678];
        for fixture in ALL_FIXTURES {
            let window = fixture.len().min(40);
            for offset in 0..window {
                if offset + 2 <= fixture.len() {
                    for value in extremes_16 {
                        for bytes in [value.to_be_bytes(), value.to_le_bytes()] {
                            let mut mutated = fixture.to_vec();
                            mutated[offset..offset + 2].copy_from_slice(&bytes);
                            let _ = probe(&mutated);
                            calls += 1;
                        }
                    }
                }
                if offset + 4 <= fixture.len() {
                    for value in extremes_32 {
                        for bytes in [value.to_be_bytes(), value.to_le_bytes()] {
                            let mut mutated = fixture.to_vec();
                            mutated[offset..offset + 4].copy_from_slice(&bytes);
                            let _ = probe(&mutated);
                            calls += 1;
                        }
                    }
                }
            }
        }

        // 4. Uniformly random bytes at random lengths, seeded for reproducibility — mostly
        //    small (every format's header lives in the first ~64 bytes for three of the four
        //    formats), with roughly 1 in 500 much larger, to occasionally exercise
        //    `probe_jpeg`'s scan loop against a long run of unstructured bytes on the rare
        //    occasion the random prefix happens to be `FF D8`.
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for i in 0..250_000usize {
            let max_len = if i % 500 == 0 { 8192 } else { 256 };
            let len = rng.next_len(max_len);
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                buf.push(rng.next_byte());
            }
            let _ = probe(&buf);
            calls += 1;
        }

        // 5. Random bytes BEHIND a real signature — the more security-relevant shape, since
        //    it is what an attacker who knows the magic bytes and only has to fake the rest
        //    would send. Not named in the brief; added because categories 1 and 4 above are
        //    unlikely to produce it on their own (a random buffer matching an 8-byte PNG
        //    signature by chance is a 1-in-2^64 event).
        let signature_prefixes: [&[u8]; 4] = [
            &PNG_1X1[..8],
            &JPEG_1X1[..2],
            &GIF_1X1[..6],
            &WEBP_VP8X_1X1[..12],
        ];
        for prefix in signature_prefixes {
            for _ in 0..12_500u32 {
                let len = rng.next_len(128);
                let mut buf = prefix.to_vec();
                for _ in 0..len {
                    buf.push(rng.next_byte());
                }
                let _ = probe(&buf);
                calls += 1;
            }
        }

        eprintln!("probe_never_panics_across_hundreds_of_thousands_of_mutations: {calls} calls");
        assert!(
            calls >= 250_000,
            "expected at least 250,000 probe() calls, ran {calls}"
        );
    }
}
