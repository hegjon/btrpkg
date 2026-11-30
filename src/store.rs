//! Content-addressed store: publishing (`convert`, `repo-update`) and `pull`. A btrpart is one table entry
//! of an index (the code calls it a chunk): up to 128 KiB of one file's data, stored the way
//! btrfs stores an extent (a zstd frame it can take as an encoded extent, or raw).
//!
//! Store layout (static files, servable by any HTTP server; `pull` reads it as a directory):
//!   PARTS/ab/<sha256>    btrpart bytes exactly as written to disk, named by the SHA-256 of
//!                        those bytes (the table's stored hash). PARTS is `pkg` inside the
//!                        store by default; a repository can put it elsewhere (`../pkg`,
//!                        shared by its architecture directories) and says so in its database
//!                        (`btrpkg.parts`). Publishing marks it NOCOMPRESS (the btrparts are
//!                        compressed already) and writes the repository format version beside
//!                        it (`version`, "0\n").
//!   NAME.btrpkg          the package's thin index (format.rs); its chunk table names the chunks
//!   NAME.btrpkg.sig      signify signature over the index header (sign.rs), when published
//!                        with a key
//! Publish writes chunks, then the signature, then the index, so a published index never refers
//! to a missing chunk or lacks its signature. Clients make the cache file NAME.pkg.tar from it
//! (cachetar.rs).
use super::*;
use std::os::unix::ffi::OsStrExt;

/// A btrpart's path in its directory, "xx/HASH" (also the key in --want files).
pub(crate) fn part_rel(h: &[u8]) -> String {
    let x = hex(h);
    format!("{}/{x}", &x[..2])
}

pub(crate) fn hpath(dir: &Path, h: &[u8]) -> PathBuf { dir.join(part_rel(h)) }

/// The thin index of package NAME (NAME-VER-REL-ARCH) in a repository, next to the package file
/// NAME.pkg.tar.EXT (`pkg_stem` gives NAME); and back.
pub(crate) const INDEX_EXT: &str = ".btrpkg";
pub(crate) fn index_rel(name: impl std::fmt::Display) -> String { format!("{name}{INDEX_EXT}") }
pub(crate) fn index_name(rel: &str) -> Option<&str> {
    rel.strip_suffix(INDEX_EXT).filter(|n| !n.is_empty() && !n.starts_with('.') && !n.contains('/'))
}
/// Its signify signature.
pub(crate) fn sig_rel(name: impl std::fmt::Display) -> String { format!("{name}{INDEX_EXT}.sig") }
/// The cache file of package NAME in a pacman cache directory: an uncompressed tar that holds
/// the index, the signature and the package (cachetar.rs); and back.
pub(crate) const CACHE_EXT: &str = ".pkg.tar";
pub(crate) fn cache_rel(name: impl std::fmt::Display) -> String { format!("{name}{CACHE_EXT}") }
pub(crate) fn cache_name(rel: &str) -> Option<&str> {
    rel.strip_suffix(CACHE_EXT).filter(|n| !n.is_empty() && !n.starts_with('.') && !n.contains('/'))
}
/// The repository format version, in `version` beside the btrparts directory.
pub(crate) const REPO_VERSION: &str = "0\n";

/// Make the btrparts directory `parts` ready for publishing: create it, mark it NOCOMPRESS (new
/// btrparts inherit the flag; they are zstd frames or data that didn't compress) and write
/// `version` beside it when it's missing.
pub(crate) fn prepare_parts(parts: &Path) -> Result<()> {
    fs::create_dir_all(parts).with_context(|| format!("create {}", parts.display()))?;
    if let Ok(d) = File::open(parts) { crate::set_nocomp(&d); }
    if let Some(root) = parts.parent() {
        let v = root.join("version");
        if fs::read_to_string(&v).ok().as_deref() != Some(REPO_VERSION) { write_atomic(&v, REPO_VERSION.as_bytes())?; }
    }
    Ok(())
}
/// Repositories: the SHA-256 of a package file an index was made from, beside the package file
/// (`PKGFILE.sha256sum`, in sha256sum's format: "HASH  PKGFILE"), so repo-update knows the file
/// is converted already.
pub(crate) fn sum_rel(pkgfile: &str) -> String { format!("{pkgfile}.sha256sum") }

/// NAME-VER-REL-ARCH -> (NAME, VER-REL)
pub(crate) fn split_stem(stem: &str) -> Option<(&str, &str)> {
    let name = pkgname(stem);
    let rest = stem.strip_prefix(name)?.strip_prefix('-')?;
    let (ver, _arch) = rest.rsplit_once('-')?;
    Some((name, ver))
}

/// syncfs(2) on the filesystem of directory `p`.
pub(crate) fn syncfs_dir(p: &Path) -> Result<()> {
    let d = File::open(p).with_context(|| p.display().to_string())?;
    ensure!(unsafe { libc::syncfs(d.as_raw_fd()) } == 0, "syncfs {}: {}", p.display(), io::Error::last_os_error());
    Ok(())
}

pub(crate) fn unhex(s: &str) -> Result<Hash> {
    ensure!(s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()), "bad hash {s:?}");
    let mut o = [0u8; 32];
    for (i, b) in o.iter_mut().enumerate() { *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)?; }
    Ok(o)
}

pub(crate) fn write_atomic(p: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() { fs::create_dir_all(d)?; }
    let tmp = { let mut t = p.as_os_str().to_owned(); t.push(format!(".tmp{}", std::process::id())); PathBuf::from(t) };
    let mut f = File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, p)?;
    Ok(())
}

/// Like `write_atomic` without the fsync (for many small files that are synced together later,
/// or not at all: a download directory that is checked before use).
pub(crate) fn write_atomic_nosync(p: &Path, data: &[u8]) -> Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(d) = p.parent() { fs::create_dir_all(d)?; }
    // unique per call: threads of one process may write files side by side
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = { let mut t = p.as_os_str().to_owned(); t.push(format!(".tmp{}.{n}", std::process::id())); PathBuf::from(t) };
    fs::write(&tmp, data)?;
    fs::rename(&tmp, p)?;
    Ok(())
}

#[derive(Default, Debug)]
pub(crate) struct PublishStats { pub chunks: u64, pub new_chunks: u64, pub new_bytes: u64, pub reused_chunks: u64, pub reused_bytes: u64, pub remapped: u64, pub index_bytes: u64 }

/// Publish a converted package (its index and its btrparts, from `build`) into STORE as
/// NAME.btrpkg plus btrparts, signed with `key` (secret key, key name) when given. Signing
/// happens here, after any remapping, because remapping rewrites the table and so the header.
/// What `publish` reuses when the same data comes framed differently (another zstd level or
/// version): the unencoded hash of every btrpart named by an index of the repositories that
/// share the btrparts directory `parts` (found under its parent, like gc finds them), mapped to
/// the btrpart as stored. Built from the indexes each time, nothing is kept on disk. An index
/// that can't be read is skipped: reuse only saves space, and `publish` checks a btrpart fully
/// before it reuses it.
pub(crate) type RawMap = HashMap<Hash, Chunk>;

pub(crate) fn raw_map(parts: &Path) -> RawMap {
    let mut m = RawMap::new();
    // no btrparts directory yet: nothing published to reuse
    let Ok(parts) = parts.canonicalize() else { return m };
    let Some(root) = parts.parent() else { return m };
    let mut dirs = Vec::new();
    if let Err(e) = crate::gc::find_repos(root, &parts, 0, &mut dirs) {
        eprintln!("btrpkg: reuse across builds: {e:#} (some indexes not seen)");
    }
    let files: Vec<PathBuf> = dirs.iter().flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
        .filter(|e| index_name(&e.file_name().to_string_lossy()).is_some() && e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path()).collect();
    let tables: Vec<Vec<Chunk>> = files.par_iter().filter_map(|p| {
        let f = File::open(p).ok()?;
        read_head(&mut BufReader::new(f)).ok().map(|(_, _, chunks, _)| chunks)
    }).collect();
    for c in tables.into_iter().flatten() { m.entry(c.raw).or_insert(c); }
    m
}

/// Publish into STORE with the btrparts in `parts` (absolute, or relative to the
/// working directory: a caller resolves a repository's relative path first). `reuse`: see
/// `raw_map` (an empty map reuses only identical btrparts).
pub(crate) fn publish(index: &[u8], items: Vec<(Chunk, Vec<u8>)>, name: &str, store: &Path, parts: &Path, key: Option<(&sign::SecretKey, &str)>, reuse: &RawMap) -> Result<PublishStats> {
    let idx = parse_index(index)?;
    ensure!(items.len() == idx.chunks.len() && items.iter().zip(&idx.chunks).all(|((c, d), t)| c == t && d.len() == c.encoded_len as usize),
        "{name}: btrparts don't match the index");

    // Decide for every chunk, in parallel: reuse (by its unencoded hash or identical stored
    // bytes), or write it. Writes go out in parallel without a per-file fsync, each distinct file
    // once, then one syncfs; the index that points at the chunks is written (and synced) last.
    enum Act<'a> { Remap(Chunk), Same, New(&'a [u8]) }
    let acts: Vec<(Chunk, Act)> = items.par_iter().map(|(c, d)| -> (Chunk, Act) {
        let (c, d) = (*c, d.as_slice());
        // Same unencoded data published before: reuse that btrpart, even if this build framed
        // it to different bytes, but only if it is there and intact (check_chunk_full covers the
        // unencoded hash, so an index naming a btrpart with other data can't get it reused)
        if let Some(m) = reuse.get(&c.raw) {
            let c2 = Chunk { compression: m.compression, encoded_len: m.encoded_len, stored: m.stored, ..c };
            if fs::read(hpath(parts, &c2.stored)).is_ok_and(|cd| check_chunk_full(0, &c2, &cd).is_ok()) {
                return (c2, Act::Remap(c));
            }
        }
        // an existing btrpart is reused only if it is intact; a damaged one is replaced
        // (identical bytes, so the full check above covers them)
        if fs::read(hpath(parts, &c.stored)).is_ok_and(|old| old == d) { (c, Act::Same) } else { (c, Act::New(d)) }
    }).collect();

    let mut st = PublishStats::default();
    let mut out = Vec::with_capacity(acts.len());
    let mut chunk_writes: HashMap<Hash, &[u8]> = HashMap::new();
    for (c2, act) in &acts {
        st.chunks += 1;
        match act {
            Act::Remap(c) => {
                if c2.stored != c.stored { st.remapped += 1; }
                st.reused_chunks += 1;
                st.reused_bytes += c2.encoded_len as u64;
            }
            Act::Same | Act::New(_) => {
                if let Act::New(d) = act {
                    if chunk_writes.insert(c2.stored, d).is_none() { st.new_chunks += 1; st.new_bytes += d.len() as u64; }
                } else {
                    st.reused_chunks += 1;
                    st.reused_bytes += c2.encoded_len as u64;
                }
            }
        }
        out.push(*c2);
    }
    prepare_parts(parts)?;
    chunk_writes.par_iter().try_for_each(|(h, d)| write_atomic_nosync(&hpath(parts, h), d))?;
    if !chunk_writes.is_empty() { syncfs_dir(parts)?; }
    let ib = if out == idx.chunks { idx.bytes.clone() } else { idx.with_chunks(&out) };
    parse_index(&ib).context("rebuilt index")?;
    st.index_bytes = ib.len() as u64;
    let ip = store.join(index_rel(name));
    let sp = store.join(sig_rel(name));
    match key {
        Some((k, kname)) => write_atomic(&sp, k.sign(&ib[..HDR], kname).as_bytes())?,
        None => { let _ = fs::remove_file(&sp); }
    }
    write_atomic(&ip, &ib)?;
    Ok(st)
}

#[derive(Default, Debug)]
#[allow(dead_code)]
pub(crate) struct PullStats {
    pub chunks: u64, pub index_bytes: u64,
    /// from older cache files of the same package (reflinked)
    pub reused_chunks: u64, pub reused_bytes: u64,
    /// from installed files (read and checked; whole pieces reflinked, tails compressed here)
    pub installed_chunks: u64, pub installed_bytes: u64, pub installed_cloned: u64,
    /// of those, from the old version's file at another path (moved_files)
    pub installed_moved: u64,
    /// downloaded
    pub fetched_chunks: u64, pub fetched_bytes: u64,
    /// of those, fetched without their padding (HTTP Range), and the zero bytes not sent
    pub ranged: u64, pub range_saved: u64,
    /// cache ranges that failed their check and were not used
    pub bad_local: u64,
    pub encoded_chunks: u64, pub raw_chunks: u64, pub fallback_chunks: u64,
    pub requests: u64, pub retries: u64,
}

/// A cache file: its index, the signature it carries and where its btrparts are.
pub(crate) struct Cache { pub file: File, pub idx: Index, pub sig: Option<Vec<u8>>, pub lay: cachetar::Layout }

/// Open a cache file made by `pull` or `pull-ids`: the index in it is checked, and the file must
/// have exactly the length of the layout that index gives.
pub(crate) fn open_cache(p: &Path) -> Result<Cache> {
    let file = File::open(p).with_context(|| format!("open {}", p.display()))?;
    let (ib, sig) = cachetar::read_members(&file).with_context(|| p.display().to_string())?;
    let idx = parse_index(&ib).with_context(|| p.display().to_string())?;
    ensure!(ib.len() as u64 == idx.hdr.index_len(), "{}: trailing data after the index", p.display());
    let lay = cachetar::layout(&idx, sig.as_deref())?;
    ensure!(file.metadata()?.len() == lay.len, "{}: not the {} bytes its index gives (damaged, or not a btrpkg cache file)", p.display(), lay.len);
    Ok(Cache { file, idx, sig, lay })
}

/// The package name of NAME-VERSION-REL-ARCH (pacman's file naming).
pub(crate) fn pkgname(name: &str) -> &str {
    let parts: Vec<&str> = name.rsplitn(4, '-').collect();
    match parts.len() { 4 => parts[3], 3 => parts[2], _ => name }
}

/// The signature published next to an index in a directory store, if any.
#[cfg(test)]
pub(crate) fn read_sig(store: &Path, name: &str) -> Option<String> {
    fs::read_to_string(store.join(sig_rel(name))).ok()
}

/// Index and signature of NAME from a source.
pub(crate) fn fetch_index(src: &net::Source, name: &str, ns: &mut net::NetStats) -> Result<(Vec<u8>, Option<String>)> {
    fetch_indexes(src, &[name], ns).pop().unwrap()
}

/// The indexes (and signatures, if there are any) of `names` from one source, all requested
/// at once (over HTTP/2 on one connection); one result per name, in order.
pub(crate) fn fetch_indexes(src: &net::Source, names: &[&str], ns: &mut net::NetStats) -> Vec<Result<(Vec<u8>, Option<String>)>> {
    let reqs: Vec<(String, usize)> = names.iter().flat_map(|n| [(index_rel(n), cachetar::MAX_INDEX), (sig_rel(n), cachetar::MAX_SIG)]).collect();
    let mut got = src.get_all(&reqs, ns).into_iter();
    names.iter().map(|name| {
        let (ib, sig) = (got.next().unwrap(), got.next().unwrap());
        let ib = ib?.with_context(|| format!("no index for {name}"))?;
        Ok((ib, sig?.map(|b| String::from_utf8_lossy(&b).into_owned())))
    }).collect()
}

/// Where a chunk's data sits in an installed file: (path, offset in the file, bytes of file data).
/// Files of the new version that aren't under ROOT at their path but whose data may be in the
/// installed old version's file at another path (renamed, or moved into a new versioned directory
/// like `/usr/lib/modules/VERSION/`): new path → old file. The old version's file list comes from
/// pacman's local database (`ROOT/var/lib/pacman/local/NAME-VERSION/files`, the entry whose
/// `%NAME%` is the package's name). A candidate is an existing regular file of the old version with
/// the same size, else with the same file name; among several, the one sharing the longest path
/// suffix (in components) with the new path. Only a guess: every range is read back and checked
/// against its unencoded hash like any installed file. Files whose btrparts all come from an older
/// cache file (`have`) are skipped.
pub(crate) fn moved_files(root: &Path, name: &str, idx: &Index, have: impl Fn(&Chunk) -> bool) -> HashMap<Vec<u8>, PathBuf> {
    let mut out = HashMap::new();
    // the new version's large files that are missing under ROOT and need data
    let mut want: Vec<(&[u8], u64)> = Vec::new();
    for e in &idx.entries {
        if e.kind != K_FILE || e.small || e.size == 0 { continue; }
        let first = idx.chunks.partition_point(|c| c.image_off < e.data_off);
        let last = idx.chunks.partition_point(|c| c.image_off < e.data_off + e.size);
        if idx.chunks[first..last].iter().all(&have) { continue; }
        if fs::symlink_metadata(root.join(std::ffi::OsStr::from_bytes(&e.path))).is_ok() { continue; }
        want.push((&e.path, e.size));
    }
    if want.is_empty() { return out; }
    let Some(old) = installed_files(root, name) else { return out };
    let mut by_size: HashMap<u64, Vec<&[u8]>> = HashMap::new();
    let mut by_name: HashMap<&[u8], Vec<&[u8]>> = HashMap::new();
    for (p, size) in &old {
        by_size.entry(*size).or_default().push(p);
        by_name.entry(base(p)).or_default().push(p);
    }
    for (p, size) in want {
        let pick = |c: Option<&Vec<&[u8]>>| -> Option<Vec<u8>> {
            c?.iter().max_by_key(|o| (base(o) == base(p), common_suffix(o, p))).map(|o| o.to_vec())
        };
        if let Some(o) = pick(by_size.get(&size)).or_else(|| pick(by_name.get(base(p)))) {
            out.insert(p.to_vec(), root.join(std::ffi::OsStr::from_bytes(&o)));
        }
    }
    out
}

fn base(p: &[u8]) -> &[u8] { p.rsplit(|&b| b == b'/').next().unwrap_or(p) }
fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    a.rsplit(|&b| b == b'/').zip(b.rsplit(|&b| b == b'/')).take_while(|(x, y)| x == y).count()
}

/// Regular files (path relative to ROOT, size) of the installed package NAME, from pacman's local
/// database under ROOT. None if it isn't installed there.
fn installed_files(root: &Path, name: &str) -> Option<Vec<(Vec<u8>, u64)>> {
    let local = root.join("var/lib/pacman/local");
    for ent in fs::read_dir(&local).ok()?.flatten() {
        let dn = ent.file_name();
        let Some(dn) = dn.to_str() else { continue };
        if !dn.starts_with(name) || dn.as_bytes().get(name.len()) != Some(&b'-') { continue; }
        let Ok(desc) = fs::read_to_string(ent.path().join("desc")) else { continue };
        if crate::repo::Desc::parse(&desc).get("%NAME%") != Some(name) { continue; }
        let files = fs::read(ent.path().join("files")).ok()?;
        let mut v = Vec::new();
        let mut in_files = false;
        for l in files.split(|&b| b == b'\n') {
            if l.starts_with(b"%") { in_files = l == b"%FILES%"; continue; }
            if !in_files || l.is_empty() || l.ends_with(b"/") { continue; }
            if l.split(|&b| b == b'/').any(|c| c == b".." || c.is_empty()) { continue; }
            if let Ok(md) = fs::symlink_metadata(root.join(std::ffi::OsStr::from_bytes(l))) {
                if md.is_file() && md.len() > 0 { v.push((l.to_vec(), md.len())); }
            }
        }
        return Some(v);
    }
    None
}

pub(crate) fn chunk_files(idx: &Index) -> HashMap<u64, (Vec<u8>, u64, u64)> {
    let mut m = HashMap::new();
    for e in &idx.entries {
        if e.kind != K_FILE || e.small || e.size == 0 { continue; }
        let mut off = 0u64;
        let first = idx.chunks.partition_point(|c| c.image_off < e.data_off);
        for c in &idx.chunks[first..] {
            if off >= e.size { break; }
            m.entry(c.image_off).or_insert_with(|| (e.path.clone(), off, (e.size - off).min(c.unencoded_len as u64)));
            off += c.unencoded_len as u64;
        }
    }
    m
}

/// Bytes of a btrpart that carry data: for a raw btrpart at the end of a file, its data up to
/// the end of the file (the rest is padding, zeros); everything else in full (a zstd frame is
/// only usable whole). Any file the btrpart holds will do: the bytes after its end are zeros in
/// the btrpart's content, and the content is checked against its SHA-256 anyway.
pub(crate) fn data_len(c: &Chunk, files: &HashMap<u64, (Vec<u8>, u64, u64)>) -> usize {
    match files.get(&c.image_off) {
        Some((_, _, dlen)) if c.compression == COMP_NONE => (*dlen as usize).min(c.encoded_len as usize),
        _ => c.encoded_len as usize,
    }
}

/// An installed file to take data from: a regular file (not followed through a final symlink) of
/// at least `end` bytes.
fn open_installed(p: &Path, end: u64) -> Option<File> {
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p).ok()?;
    let md = f.metadata().ok()?;
    (md.is_file() && md.len() >= end).then_some(f)
}

/// `dlen` bytes at `off` of a local file, zero-padded to `len`: a btrpart's unencoded data, if the
/// file still holds it.
fn read_padded(f: &File, off: u64, dlen: u32, len: u32) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len as usize];
    f.read_exact_at(&mut buf[..dlen as usize], off).ok()?;
    Some(buf)
}

pub(crate) struct PullOpts<'a> {
    /// an installed root to take unchanged data from (the package's older version, however it was
    /// installed)
    pub installed: Option<&'a Path>,
    /// fsync each cache file before it gets its name
    pub fsync: bool,
    /// one syncfs of the cache directory's filesystem before the cache files get their names
    /// (many packages at once: a cache file under its name is whole, also after a crash)
    pub syncfs: bool,
    /// called with the chunks still missing (store path, length) after all local reuse, before
    /// they are read from the source: lets another process fetch them into a directory source
    pub before_fetch: Option<&'a (dyn Fn(&[(String, usize)]) -> Result<()> + Sync)>,
    /// stop after checking local data: nothing is written; `fetched_*` in the stats say what
    /// would be downloaded (a chunk two packages need counts once, on the first)
    pub plan_only: bool,
    /// progress lines on stdout, as fetch-ids prints them (total/got/done NAME BYTES)
    pub progress: bool,
    /// where the source's btrparts are, relative to it (net::DEFAULT_PARTS unless the
    /// repository's database says otherwise)
    pub parts: &'a str,
}

impl Default for PullOpts<'_> {
    fn default() -> Self {
        PullOpts { installed: None, fsync: true, syncfs: false, before_fetch: None, plan_only: false, progress: false, parts: net::DEFAULT_PARTS }
    }
}

/// Pull NAME from a source into CACHE (see `pull_many`), with the signature the source has.
#[cfg(test)]
pub(crate) fn pull(src: &net::Source, name: &str, cache: &Path, trust: &sign::Trust, o: &PullOpts) -> Result<PullStats> {
    let mut ns = net::NetStats::default();
    let (ib, sig) = fetch_index(src, name, &mut ns)?;
    pull_index(src, name, &ib, sig.as_deref(), cache, trust, o, ns)
}

pub(crate) fn pull_index(src: &net::Source, name: &str, ib: &[u8], sig: Option<&str>, cache: &Path, trust: &sign::Trust, o: &PullOpts, ns: net::NetStats) -> Result<PullStats> {
    let mut v = pull_many(&src.parts(o.parts)?, &[PullItem { name, ib, sig, cache, trust }], o, ns)?;
    Ok(v.pop().unwrap())
}

/// One package to pull: its index (and the signature that goes into the cache file with it).
pub(crate) struct PullItem<'a> { pub name: &'a str, pub ib: &'a [u8], pub sig: Option<&'a str>, pub cache: &'a Path, pub trust: &'a sign::Trust }

/// Where a btrpart's data may be on this machine: `dlen` bytes of it at `off` of an older cache
/// file of the package or of an installed file. For a file's last btrpart `dlen` is less than its
/// unencoded length, and what follows there is not its padding.
struct Local { from: From, off: u64, dlen: u32 }
/// `Cache`: index into the job's `srcs`. `Installed`: the path, and whether it is the old
/// version's file at another path (see `moved_files`).
enum From { Cache(usize), Installed(PathBuf, bool) }

/// One package being pulled.
struct Job<'a> {
    item: &'a PullItem<'a>,
    idx: Index,
    st: PullStats,
    /// image offset of every btrpart -> (path, offset in the file, bytes of file data)
    files: HashMap<u64, (Vec<u8>, u64, u64)>,
    /// false: already in the cache
    todo: bool,
    out: Option<File>,
    tmp: PathBuf,
    /// older cache files of the package
    srcs: Vec<File>,
    /// where the btrparts go, and the first block of every gap that waits for a file's last bytes
    lay: Option<cachetar::Layout>,
}

fn whole(n: u32) -> u32 { n & !(BLOCK as u32 - 1) }

impl Job<'_> {
    /// Bytes of file data in a btrpart: less than its unencoded length for a file's last one.
    fn dlen(&self, c: &Chunk) -> u32 { self.files.get(&c.image_off).map_or(c.unencoded_len, |f| f.2 as u32) }

    /// A btrpart's stored bytes into the cache file, at every place the layout has for it
    /// (identical files: the further ones are reflinks of the first); `tail` is its file data
    /// after the whole blocks, which completes the gap behind them.
    fn put(&mut self, w: &mut ChunkWriter, i: usize, c: &Chunk, stored: &[u8], tail: &[u8]) -> Result<()> {
        let (out, lay) = (self.out.as_ref().unwrap(), self.lay.as_mut().unwrap());
        for n in 0..lay.places[i].len() {
            let p = lay.places[i][n];
            let first = lay.places[i][0];
            if n == 0 || p.whole() == 0 || clone_range_at(out, first.off, p.whole() as u64, out, p.off).is_err() {
                w.write(out, p.off, c, stored, p.whole())?;
            }
            if p.whole() < p.dlen { fill(out, &mut lay.gaps[p.gap], tail)?; }
        }
        Ok(())
    }
}

/// The last bytes of a large file into the gap behind its whole blocks: the gap's first block is
/// complete with them and written (the rest of the gap already is).
fn fill(out: &File, g: &mut cachetar::Gap, tail: &[u8]) -> Result<()> {
    ensure!(g.tail == tail.len() && g.bytes.len() == BLOCK as usize, "cache file layout: {} bytes for a gap that waits for {}", tail.len(), g.tail);
    g.bytes[..tail.len()].copy_from_slice(tail);
    out.write_all_at(&g.bytes, g.off)?;
    g.bytes = Vec::new();
    Ok(())
}

/// Pull several packages from one source into cache files (cachetar.rs). Each btrpart comes from,
/// in this order: an older cache file of the same package, an installed file of the same path
/// (or the file it moved from), or the source. Local data is read back and its unencoded hash
/// checked first, in parallel; its whole blocks are then reflinked, so nothing is compressed or
/// written again. All packages' downloads share one queue, so the connection stays busy across
/// package boundaries. Every index must pass its `trust` before anything is written. A failure
/// leaves none of the packages' cache files behind. `src` is the btrparts directory itself
/// (`Source::parts`), not the store.
pub(crate) fn pull_many(src: &net::Source, items: &[PullItem], o: &PullOpts, mut ns: net::NetStats) -> Result<Vec<PullStats>> {
    use std::collections::HashSet;
    let mut jobs: Vec<Job> = Vec::new();
    for it in items {
        let idx = read_index_checked(&mut &it.ib[..], &|h| it.trust.check(h)).with_context(|| it.name.to_string())?;
        ensure!(it.ib.len() as u64 == idx.hdr.index_len(), "{}: trailing data after the index", it.name);
        let st = PullStats { index_bytes: it.ib.len() as u64, chunks: idx.chunks.len() as u64, ..Default::default() };
        let files = chunk_files(&idx);
        jobs.push(Job { item: it, idx, st, files, todo: true, out: None, tmp: part_path(it.cache), srcs: vec![], lay: None });
    }

    // 1. per package: where each btrpart can come from (map lookups only)
    let mut plans: Vec<Vec<Option<Local>>> = Vec::new();
    for j in jobs.iter_mut() {
        // Already in the cache (cache files are checked when they are made).
        if open_cache(j.item.cache).is_ok_and(|c| c.idx.bytes == j.item.ib) {
            j.st.reused_chunks = j.st.chunks;
            j.todo = false;
            plans.push(vec![]);
            continue;
        }
        let dir = j.item.cache.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let want = pkgname(j.item.name);
        let mut local: HashMap<(Hash, u32), (usize, u64, u32)> = HashMap::new();
        for ent in fs::read_dir(dir)? {
            let p = ent?.path();
            let Some(stem) = p.file_name().and_then(|n| n.to_str()).and_then(cache_name) else { continue };
            if p == j.item.cache || pkgname(stem) != want { continue; }
            let Ok(c) = open_cache(&p) else { continue };
            j.srcs.push(c.file);
            for (ch, places) in c.idx.chunks.iter().zip(&c.lay.places) {
                if let Some(pl) = places.first() { local.entry((ch.raw, ch.unencoded_len)).or_insert((j.srcs.len() - 1, pl.off, pl.dlen)); }
            }
        }
        let moved = match o.installed { Some(root) => moved_files(root, want, &j.idx, |c| local.contains_key(&(c.raw, c.unencoded_len))), None => HashMap::new() };
        plans.push(j.idx.chunks.iter().map(|c| {
            if let Some(&(s, off, dlen)) = local.get(&(c.raw, c.unencoded_len)) { return Some(Local { from: From::Cache(s), off, dlen }); }
            let (root, (path, foff, dlen)) = (o.installed?, j.files.get(&c.image_off)?);
            Some(match moved.get(path) {
                Some(old) => Local { from: From::Installed(old.clone(), true), off: *foff, dlen: *dlen as u32 },
                None => Local { from: From::Installed(root.join(std::ffi::OsStr::from_bytes(path)), false), off: *foff, dlen: *dlen as u32 },
            })
        }).collect());
    }

    // 2. read back and check all local data, all packages at once, in parallel
    struct Checked { job: usize, chunk: usize, ok: bool, file: Option<File>, tail: Vec<u8>, data: Option<Vec<u8>> }
    let todo: Vec<(usize, usize)> = plans.iter().enumerate()
        .flat_map(|(j, p)| p.iter().enumerate().filter(|(_, l)| l.is_some()).map(move |(i, _)| (j, i))).collect();
    let checked: Vec<Checked> = todo.par_iter().map(|&(j, i)| {
        let c = &jobs[j].idx.chunks[i];
        let l = plans[j][i].as_ref().unwrap();
        let bad = |file| Checked { job: j, chunk: i, ok: false, file, tail: vec![], data: None };
        let file = match &l.from {
            From::Cache(_) => None,
            From::Installed(p, _) => match open_installed(p, l.off + l.dlen as u64) { Some(f) => Some(f), None => return bad(None) },
        };
        let src = match &l.from { From::Cache(s) => &jobs[j].srcs[*s], From::Installed(..) => file.as_ref().unwrap() };
        let Some(buf) = read_padded(src, l.off, l.dlen, c.unencoded_len) else { return bad(file) };
        if sha256(&buf) != c.raw { return bad(file); }
        let dl = jobs[j].dlen(c);
        // a reflink takes whole blocks: all the new cache file needs must be whole blocks here too
        let fits = whole(l.dlen) >= whole(dl);
        Checked { job: j, chunk: i, ok: true, file, tail: buf[whole(dl) as usize..dl as usize].to_vec(), data: (!fits).then_some(buf) }
    }).collect();

    if o.plan_only {
        let mut seen: HashSet<Hash> = HashSet::new();
        let ok: HashSet<(usize, usize)> = checked.iter().filter(|c| c.ok).map(|c| (c.job, c.chunk)).collect();
        for (j, job) in jobs.iter_mut().enumerate().filter(|(_, job)| job.todo) {
            for (i, c) in job.idx.chunks.iter().enumerate() {
                if ok.contains(&(j, i)) {
                    job.st.installed_chunks += 1;
                    if matches!(plans[j][i], Some(Local { from: From::Installed(_, true), .. })) { job.st.installed_moved += 1; }
                } else if seen.insert(c.stored) {
                    job.st.fetched_chunks += 1;
                    job.st.fetched_bytes += c.encoded_len as u64;
                }
            }
        }
        return Ok(jobs.into_iter().map(|j| j.st).collect());
    }

    let result = (|| -> Result<()> {
        let mut w = ChunkWriter::new()?;
        // 3. the cache files: all that isn't a large file's whole blocks is written now, except
        // the blocks that start with a large file's last bytes
        for j in jobs.iter_mut().filter(|j| j.todo) {
            let _ = fs::remove_file(&j.tmp);
            let out = OpenOptions::new().read(true).write(true).create_new(true).mode(0o644).open(&j.tmp)?;
            set_nocomp(&out);
            let mut lay = cachetar::layout(&j.idx, j.item.sig.map(str::as_bytes))?;
            for g in lay.gaps.iter_mut() {
                let keep = if g.tail > 0 { BLOCK as usize } else { 0 };
                w.write_plain(&out, g.off + keep as u64, &g.bytes[keep..])?;
                g.bytes.truncate(keep);
            }
            (j.out, j.lay) = (Some(out), Some(lay));
        }

        // 4. local data that checked out: its whole blocks are reflinked, a file's last bytes
        // complete the gap behind them; what can't be reflinked is compressed and written (5.)
        let mut can_clone = true;
        let mut done: HashSet<(usize, usize)> = HashSet::new();
        let mut plain: Vec<(usize, usize, Vec<u8>)> = Vec::new();
        for ck in checked {
            let (j, i) = (ck.job, ck.chunk);
            let c = jobs[j].idx.chunks[i];
            let l = plans[j][i].as_ref().unwrap();
            let Job { srcs, out, lay, st, .. } = &mut jobs[j];
            if !ck.ok {
                if matches!(l.from, From::Cache(_)) { st.bad_local += 1; }
                continue;
            }
            done.insert((j, i));
            let (out, lay) = (out.as_ref().unwrap(), lay.as_mut().unwrap());
            let src = match &l.from { From::Cache(s) => &srcs[*s], From::Installed(..) => ck.file.as_ref().unwrap() };
            let mut cloned = ck.data.is_none() && can_clone;
            for n in 0..lay.places[i].len() {
                let p = lay.places[i][n];
                if !cloned || p.whole() == 0 { continue; }
                if let Err(e) = clone_range_at(src, l.off, p.whole() as u64, out, p.off) {
                    eprintln!("btrpkg: reflink unavailable ({e}); copying instead");
                    (can_clone, cloned) = (false, false);
                }
            }
            if cloned {
                for n in 0..lay.places[i].len() {
                    let p = lay.places[i][n];
                    if p.whole() < p.dlen { fill(out, &mut lay.gaps[p.gap], &ck.tail)?; }
                }
            } else {
                plain.push((j, i, match ck.data {
                    Some(d) => d,
                    None => read_padded(src, l.off, l.dlen, c.unencoded_len).context("reading local data again")?,
                }));
            }
            match l.from {
                From::Cache(_) => { st.reused_chunks += 1; st.reused_bytes += c.encoded_len as u64; }
                From::Installed(_, moved) => {
                    st.installed_chunks += 1;
                    st.installed_bytes += c.unencoded_len as u64;
                    st.installed_cloned += cloned as u64;
                    st.installed_moved += moved as u64;
                }
            }
        }
        // 5. local data without a reflink: compressed here (in parallel) like a btrpart
        let framed = plain.into_par_iter().map(|(j, i, d)| -> Result<(usize, usize, Chunk, Vec<u8>, Vec<u8>)> {
            let c = jobs[j].idx.chunks[i];
            let dl = jobs[j].dlen(&c);
            let tail = d[whole(dl) as usize..dl as usize].to_vec();
            let (comp, b) = frame(d)?;
            Ok((j, i, Chunk { compression: comp, encoded_len: b.len() as u32, ..c }, b, tail))
        }).collect::<Result<Vec<_>>>()?;
        for (j, i, c, b, tail) in framed { jobs[j].put(&mut w, i, &c, &b, &tail)?; }

        // 6. one download queue for everything still missing, checked in parallel as it arrives
        let missing: Vec<(usize, usize)> = jobs.iter().enumerate().filter(|(_, job)| job.todo)
            .flat_map(|(j, job)| (0..job.idx.chunks.len()).map(move |i| (j, i))).filter(|k| !done.contains(k)).collect();
        let items: Vec<(String, usize, usize)> = missing.iter().map(|&(j, i)| {
            let c = &jobs[j].idx.chunks[i];
            (part_rel(&c.stored), c.encoded_len as usize, data_len(c, &jobs[j].files))
        }).collect();
        // progress: bytes each package still needs from the source
        let mut need = vec![0u64; jobs.len()];
        for &(j, i) in &missing { need[j] += jobs[j].idx.chunks[i].encoded_len as u64; }
        let say = |line: String| {
            if o.progress { let mut out = std::io::stdout().lock(); let _ = writeln!(out, "{line}"); let _ = out.flush(); }
        };
        for (j, n) in need.iter().enumerate() { say(format!("total\t{}\t{n}", jobs[j].item.name)); }
        let mut got = vec![0u64; jobs.len()];
        if let Some(hook) = o.before_fetch {
            // the same chunk can be missing for two packages; ask for it once
            let mut seen = HashSet::new();
            let uniq: Vec<(String, usize)> = items.iter().filter(|(r, _, _)| seen.insert(r.clone())).map(|(r, l, _)| (r.clone(), *l)).collect();
            hook(&uniq)?;
        }
        src.get_many(&items, &mut ns, |batch| {
            // each btrpart against its stored hash; of a file's last one, the file's last bytes
            let tails: Vec<Vec<u8>> = batch.par_iter().map(|(k, d)| -> Result<Vec<u8>> {
                let (j, i) = missing[*k];
                let c = &jobs[j].idx.chunks[i];
                check_chunk(i, c, d).with_context(|| jobs[j].item.name.to_string())?;
                let (dl, wh) = (jobs[j].dlen(c) as usize, whole(jobs[j].dlen(c)) as usize);
                Ok(match c.compression {
                    _ if wh == dl => vec![],
                    COMP_ZSTD => decode_chunk(c, d).with_context(|| jobs[j].item.name.to_string())?[wh..dl].to_vec(),
                    _ => d[wh..dl].to_vec(),
                })
            }).collect::<Result<_>>()?;
            for ((k, d), tail) in batch.into_iter().zip(tails) {
                let (j, i) = missing[k];
                let c = jobs[j].idx.chunks[i];
                jobs[j].st.fetched_chunks += 1;
                jobs[j].st.fetched_bytes += d.len() as u64;
                got[j] += d.len() as u64;
                jobs[j].put(&mut w, i, &c, &d, &tail)?;
            }
            for (j, g) in got.iter().enumerate() { if need[j] > 0 { say(format!("got\t{}\t{g}", jobs[j].item.name)); } }
            Ok(())
        })?;
        for j in jobs.iter() { say(format!("done\t{}", j.item.name)); }
        // the writer is shared: its counts go on the first package, like the request counts
        if let Some(j) = jobs.first_mut() { (j.st.encoded_chunks, j.st.raw_chunks, j.st.fallback_chunks) = (w.encoded_chunks, w.raw_chunks, w.fallback_chunks); }
        for j in jobs.iter().filter(|j| j.todo) {
            let (out, lay) = (j.out.as_ref().unwrap(), j.lay.as_ref().unwrap());
            ensure!(lay.gaps.iter().all(|g| g.bytes.is_empty()), "{}: a file's last bytes never arrived", j.item.name);
            out.set_len(lay.len)?;
            if o.fsync { out.sync_all()?; }
        }
        if o.syncfs {
            if let Some(d) = jobs.iter().find(|j| j.todo).and_then(|j| j.item.cache.parent()) { syncfs_dir(d)?; }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for j in &jobs { if j.out.is_some() { let _ = fs::remove_file(&j.tmp); } }
        return Err(e);
    }
    for j in jobs.iter().filter(|j| j.todo) { fs::rename(&j.tmp, j.item.cache)?; }
    if let Some(j) = jobs.first_mut() { (j.st.requests, j.st.retries, j.st.ranged, j.st.range_saved) = (ns.requests, ns.retries, ns.ranged, ns.saved); }
    Ok(jobs.into_iter().map(|j| j.st).collect())
}
