//! The cache file: a plain uncompressed tar, `NAME.pkg.tar`, that pacman, bsdtar and paccache read
//! like any package file, laid out so that btrfs holds the large files' data as the btrparts
//! themselves.
//!
//!   .BTRPKG          the package's index (the repository's NAME.btrpkg, byte for byte); always
//!                    the first member, so the index starts at byte 512
//!   .BTRPKG.sig      its signify signature, when the repository has one
//!   entries          one member per index entry, in index order (pacman's root dotfiles too)
//!   zeros            the end of the archive, up to a 4 KiB multiple
//!
//! pacman ignores root members whose names start with a dot. A large file's member carries a pax
//! record `BTRPKG.pad` sized so that the file's data starts on a 4 KiB boundary. The file's whole
//! 4 KiB blocks are then its btrparts as stored (encoded extents), and installing it reflinks
//! them. Everything else is ordinary data, written in "gaps" that run from one 4 KiB boundary to
//! another: headers, small files, and each large file's last partial block together with the
//! headers that follow it.
//!
//! The layout is a function of the index and the signature alone, so a reader finds every btrpart
//! of a cache file from the `.BTRPKG` member at its start, and a cache file is whole when it has
//! exactly the layout's length.
use crate::format::*;
use anyhow::{ensure, Context, Result};
use std::fs::File;
use std::os::unix::fs::FileExt;

pub(crate) const INDEX_MEMBER: &[u8] = b".BTRPKG";
pub(crate) const SIG_MEMBER: &[u8] = b".BTRPKG.sig";
const PAD_KEY: &str = "BTRPKG.pad";
/// Largest signature kept in a cache file (signify's are about 150 bytes).
pub(crate) const MAX_SIG: usize = 4096;
/// Largest index read from a cache file or a repository (ansible's, the largest seen, is 3.6 MB).
pub(crate) const MAX_INDEX: usize = 256 << 20;

/// Bytes between two 4 KiB boundaries that are not whole blocks of a large file.
pub(crate) struct Gap {
    pub off: u64,
    pub bytes: Vec<u8>,
    /// how many of the first bytes are the end of the large file before the gap: zeros here,
    /// filled in from that file's last btrpart
    pub tail: usize,
}

/// One place of a btrpart's data in the cache file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub off: u64,
    /// bytes of file data in the btrpart: its unencoded length, or less for a file's last
    /// btrpart, whose padding the cache file doesn't hold
    pub dlen: u32,
    /// the gap after the file's whole blocks: bytes `whole()..dlen` are its first bytes
    pub gap: usize,
}

impl Place {
    /// The bytes in whole 4 KiB blocks: what is written at `off` (and reflinked from there).
    pub fn whole(&self) -> u32 { self.dlen & !(BLOCK as u32 - 1) }
}

pub(crate) struct Layout {
    /// length of the cache file
    pub len: u64,
    pub gaps: Vec<Gap>,
    /// per btrpart of the index, where its data goes: once, or once per file with that content
    pub places: Vec<Vec<Place>>,
}

fn pad512(v: &mut Vec<u8>) { v.resize(v.len().div_ceil(512) * 512, 0); }

fn octal(field: &mut [u8], v: u64) {
    let s = format!("{:0w$o}", v, w = field.len() - 1);
    field[..s.len()].copy_from_slice(s.as_bytes());
}

/// A ustar header. Values that don't fit their field are left zero or cut: the member's pax
/// records carry them.
fn header(name: &[u8], kind: u8, mode: u32, uid: u32, gid: u32, size: u64, mtime: i64, link: &[u8]) -> [u8; 512] {
    let mut h = [0u8; 512];
    let n = name.len().min(100);
    h[..n].copy_from_slice(&name[..n]);
    octal(&mut h[100..108], (mode & 0o7777) as u64);
    octal(&mut h[108..116], if uid as u64 <= MAX_ID { uid as u64 } else { 0 });
    octal(&mut h[116..124], if gid as u64 <= MAX_ID { gid as u64 } else { 0 });
    octal(&mut h[124..136], if size <= MAX_OCTAL12 { size } else { 0 });
    octal(&mut h[136..148], if (0..=MAX_OCTAL12 as i64).contains(&mtime) { mtime as u64 } else { 0 });
    h[156] = kind;
    let l = link.len().min(100);
    h[157..157 + l].copy_from_slice(&link[..l]);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    h
}
const MAX_ID: u64 = 0o7777777;
const MAX_OCTAL12: u64 = 0o77777777777;

/// A pax record: "LEN KEY=VALUE\n", LEN counting itself.
fn record(out: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let base = key.len() + value.len() + 3;
    let mut len = base + 1;
    while len != base + len.to_string().len() { len += 1; }
    out.extend_from_slice(format!("{len} ").as_bytes());
    out.extend_from_slice(key);
    out.push(b'=');
    out.extend_from_slice(value);
    out.push(b'\n');
}

/// One member's headers appended to `out`, which holds the cache file from `start` on. With
/// `align`, the bytes after them (the member's data) start on a 4 KiB boundary.
fn member(out: &mut Vec<u8>, start: u64, path: &[u8], kind: u8, e: &Entry, size: u64, link: &[u8], align: bool) {
    let mut recs = Vec::new();
    // Names are bytes, as in makepkg's package files (bsdtar in the C locale): a pax path that
    // isn't plain ASCII says so, or a reader in a locale without those characters warns about
    // the entry, which pacman takes for the end of the package.
    let long = |s: &[u8]| s.len() > 100;
    if (long(path) && !path.is_ascii()) || (long(link) && !link.is_ascii()) { record(&mut recs, b"hdrcharset", b"BINARY"); }
    if long(path) { record(&mut recs, b"path", path); }
    if long(link) { record(&mut recs, b"linkpath", link); }
    if e.uid as u64 > MAX_ID { record(&mut recs, b"uid", e.uid.to_string().as_bytes()); }
    if e.gid as u64 > MAX_ID { record(&mut recs, b"gid", e.gid.to_string().as_bytes()); }
    if size > MAX_OCTAL12 { record(&mut recs, b"size", size.to_string().as_bytes()); }
    if !(0..=MAX_OCTAL12 as i64).contains(&e.mtime) { record(&mut recs, b"mtime", e.mtime.to_string().as_bytes()); }
    for (k, v) in &e.xattrs { record(&mut recs, &[b"SCHILY.xattr.", k.as_slice()].concat(), v); }
    let pos = start + out.len() as u64;
    debug_assert!(pos % 512 == 0);
    if align && (!recs.is_empty() || (pos + 512) % BLOCK != 0) {
        // the data starts at pos + 512 (pax header) + 512 k (records) + 512 (header): the
        // smallest k that holds the records and lands on a boundary, filled exactly
        let have = recs.len().div_ceil(512).max(1);
        let k = (have..have + 8).find(|k| (pos + 1024 + 512 * *k as u64) % BLOCK == 0).unwrap();
        if k > recs.len().div_ceil(512) {
            let len = k * 512 - recs.len();
            let fill = len - len.to_string().len() - PAD_KEY.len() - 3;
            recs.extend_from_slice(format!("{len} {PAD_KEY}=").as_bytes());
            recs.resize(recs.len() + fill, b'0');
            recs.push(b'\n');
        }
    }
    if !recs.is_empty() {
        out.extend_from_slice(&header(b"././@PaxHeader", b'x', 0o644, 0, 0, recs.len() as u64, 0, b""));
        out.extend_from_slice(&recs);
        pad512(out);
    }
    out.extend_from_slice(&header(path, kind, e.mode, e.uid, e.gid, size, e.mtime, link));
}

/// The cache file of an index (already checked: `check_entries`) and its signature.
pub(crate) fn layout(idx: &Index, sig: Option<&[u8]>) -> Result<Layout> {
    let mut gaps: Vec<Gap> = Vec::new();
    let mut places: Vec<Vec<Place>> = vec![Vec::new(); idx.chunks.len()];
    // the gap being built: it starts at `start`, and its first `tail` bytes are a large file's end
    let (mut start, mut tail, mut buf) = (0u64, 0usize, Vec::new());
    let plain = Entry { mode: 0o644, ..Default::default() };
    member(&mut buf, start, INDEX_MEMBER, b'0', &plain, idx.bytes.len() as u64, b"", false);
    buf.extend_from_slice(&idx.bytes);
    pad512(&mut buf);
    if let Some(s) = sig {
        ensure!(s.len() <= MAX_SIG, "signature of {} bytes", s.len());
        member(&mut buf, start, SIG_MEMBER, b'0', &plain, s.len() as u64, b"", false);
        buf.extend_from_slice(s);
        pad512(&mut buf);
    }
    for e in &idx.entries {
        match e.kind {
            K_DIR => {
                let mut p = e.path.clone();
                p.push(b'/');
                member(&mut buf, start, &p, b'5', e, 0, b"", false);
            }
            K_SYMLINK => member(&mut buf, start, &e.path, b'2', e, 0, &e.target, false),
            K_HARDLINK => member(&mut buf, start, &e.path, b'1', e, 0, &e.target, false),
            K_FILE if e.small => {
                member(&mut buf, start, &e.path, b'0', e, e.size, b"", false);
                buf.extend_from_slice(&idx.small[e.data_off as usize..(e.data_off + e.size) as usize]);
                pad512(&mut buf);
            }
            K_FILE => {
                member(&mut buf, start, &e.path, b'0', e, e.size, b"", true);
                let data = start + buf.len() as u64;
                debug_assert!(data % BLOCK == 0);
                let whole = e.size & !(BLOCK - 1);
                gaps.push(Gap { off: start, bytes: std::mem::take(&mut buf), tail });
                // the file's whole blocks are no gap's; the next gap starts with what is left
                // of it, then the zeros tar pads a member's data with
                start = data + whole;
                tail = (e.size - whole) as usize;
                buf.resize(tail.div_ceil(512) * 512, 0);
                let first = idx.chunks.partition_point(|c| c.image_off < e.data_off);
                for (k, c) in idx.chunks.iter().enumerate().skip(first) {
                    let rel = c.image_off - e.data_off;
                    if rel >= e.size { break; }
                    let dlen = (e.size - rel).min(c.unencoded_len as u64) as u32;
                    places[k].push(Place { off: data + rel, dlen, gap: gaps.len() });
                }
            }
            k => anyhow::bail!("unknown entry kind {k}"),
        }
    }
    // the end of the archive: two zero blocks, then zeros up to a 4 KiB multiple
    let end = (start + buf.len() as u64 + 1024).div_ceil(BLOCK) * BLOCK;
    buf.resize((end - start) as usize, 0);
    gaps.push(Gap { off: start, bytes: buf, tail });
    Ok(Layout { len: end, gaps, places })
}

fn field_is(h: &[u8], name: &[u8]) -> bool {
    h[..100].starts_with(name) && h[name.len()] == 0 && h[156] == b'0' && &h[257..263] == b"ustar\0"
}

fn field_size(h: &[u8]) -> Result<usize> {
    let s = std::str::from_utf8(&h[124..135]).ok().context("bad size field")?;
    Ok(usize::from_str_radix(s, 8).ok().context("bad size field")?)
}

/// Does a file that starts with these bytes look like a cache file?
pub(crate) fn is_cache(head: &[u8]) -> bool { head.len() >= 512 && field_is(head, INDEX_MEMBER) }

/// The index and the signature at the start of a cache file, as bytes (nothing is checked).
pub(crate) fn read_members(f: &File) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let mut h = [0u8; 512];
    f.read_exact_at(&mut h, 0).context("not a btrpkg cache file")?;
    ensure!(is_cache(&h), "not a btrpkg cache file");
    let n = field_size(&h)?;
    // nothing is allocated for a length the file can't hold
    ensure!(n <= MAX_INDEX && 512 + n as u64 <= f.metadata()?.len(), "cache file shorter than its index");
    let mut index = vec![0u8; n];
    f.read_exact_at(&mut index, 512)?;
    let next = 512 + n.div_ceil(512) as u64 * 512;
    let mut sig = None;
    if f.read_exact_at(&mut h, next).is_ok() && field_is(&h, SIG_MEMBER) {
        let n = field_size(&h)?;
        ensure!(n <= MAX_SIG, "signature of {n} bytes");
        let mut s = vec![0u8; n];
        f.read_exact_at(&mut s, next + 512).context("cache file shorter than its signature")?;
        sig = Some(s);
    }
    Ok((index, sig))
}
