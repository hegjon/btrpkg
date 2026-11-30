# btrpkg

A package format, repository tool and pacman integration for Omarchy (and Arch) on btrfs. A
package's large files are stored as **btrparts**: pieces of up to 128 KiB of one file's data,
each already in btrfs's on-disk form (a zstd frame, or raw data). The client writes them into the
pacman cache with `BTRFS_IOC_ENCODED_WRITE`, so the kernel neither decompresses nor recompresses
them. The cache file is a plain tar (`NAME.pkg.tar`, which stock pacman reads too) laid out so
that installing a file reflinks its 4 KiB blocks out of it: the data is not decompressed, written
or compressed again at install time (only a file's last partial block is copied), and the
installed files share their extents with the cache. Btrparts are content-addressed, so an upgrade
downloads only those it can't take from the installed version or an older cache file.

Repositories keep the plain `.pkg.tar.zst` beside the btrpkg data: stock pacman reads the same
database and ignores the btrpkg fields, and pacman-btrpkg falls back to the package file whenever
the btrpkg path can't be used or would download more.

**Status (2026-11-30): lab trial.** A mirror on the desktop serves Omarchy's edge repository and
Arch's core/extra for x86_64, and Omarchy, ALARM and asahi-alarm for aarch64, at
`http://192.168.2.2:1764/`. Four lab machines (x200, t460s, t490, macmini-m1) are clients, with
pacman-btrpkg from the `[btrpkg]` CI repository. Signing uses a test key, and the CI packages are
unsigned. How it got here, with all measurements: `HISTORY.md` (the lab notebook, newest first).

Contents: [What it saves](#what-it-saves) · [Install workflow](#install-workflow) ·
[Upgrades: what gets downloaded](#upgrades-what-gets-downloaded) ·
[Repository workflow](#repository-workflow) · [Repository layout](#repository-layout) ·
[File forms](#file-forms) · [Trust](#trust) · [Sync database: btrdb](#sync-database-btrdb) ·
[Commands](#commands) · [Packages and CI](#packages-and-ci) · [Format](#format-version-0) ·
[Tests](#tests) · [Open decisions and known gaps](#open-decisions-and-known-gaps)

Other documents: `HISTORY.md` (lab notebook and measurements), `libalpm/README.md` (the pacman patches), `mirror/README.md` (the mirror),
`packaging/README.md` (the packages), `btrdb/README.md` (the sync database prototype),
`PLAN.md` (plans and status), `src/format.rs` (the format, in full).

## What it saves

Measured 2026-11-30 unless a row says otherwise. In short: an upgrade downloads about half of what
stock pacman does and writes a fraction of it; a first install downloads the same and, for
packages that come as their package file, writes the same.

### Download

**Upgrades.** The mirror keeps the previous version of every package beside the current one: 291
such pairs on 2026-11-30. For each, what the client fetches when the previous version is on the
machine (the index plus the btrparts whose data the previous version doesn't have), computed from
the indexes, against the package file stock pacman downloads:

| repository | upgrades | package files | btrpkg | pacman-btrpkg (size rule) | of them as package file |
|---|---:|---:|---:|---:|---:|
| Arch core + extra, x86_64 | 92 | 802.6 MB | 380.9 MB (47%) | 337.2 MB (42%) | 55 |
| Arch Linux ARM + asahi, aarch64 | 107 | 1,005.9 MB | 569.6 MB (57%) | 501.9 MB (50%) | 65 |
| Omarchy, x86_64 | 39 | 905.6 MB | 549.4 MB (61%) | 539.1 MB (60%) | 5 |
| Omarchy, aarch64 | 53 | 979.0 MB | 547.2 MB (56%) | 544.0 MB (56%) | 7 |
| all | 291 | 3,693.1 MB | 2,047.1 MB (55%) | 1,922.2 MB (52%) | 132 |

- The size rule: a package whose btrpkg download would be larger than its package file comes as
  the package file (see "Install workflow"). That is the case for more than half of Arch's
  upgrades: small packages, and rebuilds in which every file changed.
- The saving comes from large packages that change in part: linux-firmware-intel 20261019 →
  20261124 is 30.5 MB instead of 152.7 MB, linux-firmware-nvidia 0.2 MB instead of 104.6 MB,
  omarchy-themes-intros 19.6 MB instead of 146.8 MB, google-chrome 142.8 MB instead of 209.4 MB.
  A kernel changes almost everywhere (linux-omarchy 7.3.6-15 → 16: 166.2 MB instead of 199.6 MB),
  and a rebuilt chromium is larger as btrpkg (136.0 MB against 132.8 MB), so it comes as its
  package file.

**First installs.** With nothing on the machine to reuse, the download is the index and every
btrpart. Btrparts are compressed per 128 KiB of one file at zstd 12; a package file is one zstd
stream over everything, which for Arch's packages is a good deal smaller:

| repository | packages | package files | btrpkg | pacman-btrpkg (size rule) | of them as package file |
|---|---:|---:|---:|---:|---:|
| Arch core + extra, x86_64 | 828 | 2,200.1 MB | 2,757.5 MB (125%) | 2,200.1 MB | 827 |
| Arch Linux ARM + asahi, aarch64 | 919 | 2,902.9 MB | 3,864.4 MB (133%) | 2,898.8 MB | 917 |
| Omarchy, x86_64 | 58 | 1,080.2 MB | 1,084.1 MB (100%) | 1,067.0 MB (99%) | 19 |
| Omarchy, aarch64 | 92 | 1,719.8 MB | 1,679.2 MB (98%) | 1,647.7 MB (96%) | 29 |

So a first install never downloads more than stock pacman, but nearly every Arch package then
comes as its package file and is installed the stock way: on a new system (`pacstrap-btrpkg`)
btrpkg's part is Omarchy's own packages, whose btrparts are about the size of their package
files. The upgrades after it are where the download shrinks.

### Disk writes

What reaches the filesystem for one upgrade, hyprland 0.57.1-2 → 0.57.2-2 (both versions converted
into a scratch repository; byte counts from the cache file):

| | stock pacman | pacman-btrpkg |
|---|---:|---:|
| downloaded | 53.7 MB (the package file) | 6.1 MB (index 0.17 MB, 144 of 647 btrparts) |
| written to the cache | 53.7 MB | 5.9 MB of btrparts, as they came + 2.0 MB: the index, tar headers, small files and last blocks |
| written installing | 68.5 MB of file data, decompressed and compressed again by the mount (zstd:3) | 1.0 MB (503 small files, the last partial block of 142 large files) |
| not written | | 48.0 MB of btrparts reflinked from the 0.57.1 cache file or its installed files; 67.6 MB of file data reflinked from the cache file |

With pacman's download sandbox the 5.9 MB pass through `download-btrpkg/` first, so they are
written twice (without it, as in pacstrap, once).

On the lab, device writes and time were last measured on 2026-11-21 (`bench/lab-pacman-e2e.sh`:
`pacman -S` of Omarchy package upgrades, 3 rounds, snapper reset in between, writes counted on the
root partition below LUKS2; every installed file identical to stock pacman's). That was with the
earlier cache-file form and before the size rule, so the numbers are due again:

| host | targets | stock pacman | pacman-btrpkg | written stock / btrpkg |
|---|---|---:|---:|---:|
| p14s (Ryzen 7 5850U, NVMe) | 5 upgrades | 5.15 s | 2.07 s | 685 / 113 MB |
| t460s (i7-6600U, NVMe) | 10 upgrades | 9.02 s | 5.83 s | 729 / 213 MB |
| x200 (Core 2 Duo P8400, SATA SSD) | 10 upgrades | 35.00 s | 21.12 s | 758 / 212 MB |

### What it costs

- A repository that serves both forms stores 1.7 to 2 times what a plain one does (see
  "Repository workflow").
- The client reads back and hashes the local data it reuses (SHA-256); on the two-core x200 that,
  not the network, was most of the time above.
- First installs gain nothing where the package file is the smaller download (the table above).

## Install workflow

`pacman-btrpkg` is Arch's pacman 7.1.0 (`54d94116`) plus the patches in `libalpm/`
(`libalpm/README.md`), installed beside the system pacman (`/usr/bin/pacman-btrpkg`,
`/etc/pacman-btrpkg.conf`, which includes `/etc/pacman.conf` and sets
`BtrPkgHelper = /usr/bin/btrpkg`). With a helper set and the cache on btrfs, a sync target with
btrpkg fields in the database comes as the cache file `NAME.pkg.tar`. The steps of
`pacman-btrpkg -S hyprland` on a machine with 0.57.1-2 installed (numbers: the scratch repository
of "What it saves"):

| step | who | network | disk |
|---|---|---|---|
| 1. plan | `btrpkg fetch-ids --index-only` (as `DownloadUser`), then `btrpkg pull-ids --plan` (root) | index and signature: 167,269 B + a signature of about 150 B | reads the local data that may be reused and hashes it: 503 of 647 btrparts are there |
| 2. decide | libalpm | | 6.1 MB to fetch against a 53.7 MB package file: comes as btrpkg; the summary shows 6.1 MB |
| 3. download | `btrpkg fetch-ids --want` (as `DownloadUser`, seccomp + Landlock) | 144 btrparts, 5.93 MB, each checked against its hash | writes only to `CACHEDIR/download-btrpkg/` |
| 4. assemble | `btrpkg pull-ids` (root, no network) | | `hyprland-0.57.2-2-x86_64.pkg.tar`: 144 btrparts as encoded extents, 503 reflinked from local data, 2.0 MB of headers, small files and last blocks; one `syncfs`, then the file gets its name |
| 5. check | libalpm | | index against the database's ID and its signature; every member against the index |
| 6. install | pacman's own extraction | | 142 large files: 16,497 blocks reflinked from the cache file, 240,404 B of last partial blocks copied; 503 small files written; scripts, backups/`.pacnew`, hooks and the local database as usual |

- **Plan.** `_alpm_sync_prepare` runs step 1 for all targets of a repository at once, so the
  transaction summary and the free-space check show the real download size.
- **Where a btrpart comes from** (step 1, details under "Upgrades: what gets downloaded"): an
  older cache file of the package, the installed file at the same path or the file it moved
  from, and only then the network. Local data is read back and its hash compared before it
  counts.
- **Two processes.** The one that talks to the network can write only into the download
  directory and runs nothing; the one that writes the cache has no network and reads the download
  directory through `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)`. Servers are tried in order
  (CacheServer first); an interrupted download resumes. With the sandbox off (`DisableSandbox`,
  pacstrap) one root `pull-ids` per server does steps 3 and 4 and writes each btrpart once.
- **Install.** The cache file is a tar, so everything pacman does with a package file works on
  it unchanged. Only the placing of large files differs: a new file next to the target gets the
  whole blocks by reflink and the rest by copy, then owner, mode, xattrs and mtime, then the
  rename.
- **Afterwards** the installed files share their extents with the cache file, and the cache file
  is what the next version's step 1 reuses. `pacman -Sc`, `paccache` and
  `btrpkg cache-clean` (weekly timer, keeps 3 versions) remove old ones; the installed files keep
  their extents.

Network: every request of a btrpkg process goes through one long-lived curl multi handle, so a run
opens one connection per server (HTTP/2 or 3; up to 8 kept-alive ones over HTTP/1.1) and keeps it
for all its downloads: the indexes and signatures, all requested at once, then the btrparts.
Checking and writing btrparts runs on a thread of its own, so the transfer loop keeps reading and
acknowledging (QUIC is in userspace). At 50 ms round-trip time, planning an upgrade of 100 packages
takes 0.36 s over HTTP/2 and 0.28 s over HTTP/3 (`bench/net-latency-bench.sh`). The plan and the
download are two runs (pacman asks in between), so a transaction opens two connections.

Fallbacks to the package file (checked by sha256sum and OpenPGP as usual, installed the stock
way): no server has the index (a database older than what the servers keep), the btrpkg download
of a repository fails, or the planned btrpkg download (missing btrparts plus the index) is larger
than the package file. A `.pkg.tar.*` already in the cache wins over btrpkg (offline mirrors).

The size rule catches packages whose files are already compressed (kernel modules as `.ko.zst`)
or are many small files, and nearly every package on a first install: btrparts are compressed per
128 KiB of one file, without the package file's whole-stream window. On p14s, from the mirror
with 7.2.15-2 installed, `-Sw` of 7.2.15-4:

| package | btrpkg download | package file | comes as |
|---|---:|---:|---|
| linux-omarchy | 192,832,586 B | 183,505,130 B | package file |
| linux-omarchy-headers | 73,129,120 B | 94,555,581 B | btrpkg |

The summary showed 244.75 MiB instead of 253.64 MiB. Local data counts: a package that is bigger
as btrpkg on a fresh machine can still come as btrpkg in an upgrade that reuses most of it.

Also: `pacman -U NAME.pkg.tar` (a cache file, checked against the signature inside it),
`pacstrap-btrpkg` (new systems) and `makebtrpkg` (makepkg that also converts the packages).

## Upgrades: what gets downloaded

Example, measured with both versions converted into a scratch repository: hyprland 0.57.1-2 →
0.57.2-2 has 647 btrparts, 503 of them (48.0 MB) identical to 0.57.1's. The download is the index
(167,269 B) and 144 btrparts (5.93 MB): about 6.1 MB instead of the 53.7 MB `.pkg.tar.zst`.

Every btrpart in the new index's table carries the SHA-256 of its uncompressed data. `pull-ids`
(root, no network) gives each one a source, in this order:

1. An older cache file of the same package (`hyprland-0.57.1-2-x86_64.pkg.tar`): the whole cache
   files in CACHEDIR with the same package name, looked up by (uncompressed hash, length) in
   their btrpart tables.
2. The installed file at the same path: the index's entries say which file and offset each btrpart
   belongs to; the file must exist under the root and be long enough. If nothing is at that path,
   the old version's file it most likely moved from (see "Moved files" below).
3. Otherwise: download `pkg/xx/HASH` (named by its stored-bytes hash).

Candidates from 1 and 2 are read back and hashed; only a match counts, so a locally changed or
damaged file just means a download. A match's whole 4 KiB blocks are reflinked into the new cache
file, from a cache file and from an installed file alike, and a file's last bytes (less than a
block) are copied; nothing is compressed again.
Only the same package's cache files and installed files are searched, not other packages.

The same pass serves both steps of a transaction: `pull-ids --plan` counts the missing bytes (the
download size pacman shows), and `pull-ids --fetch-via FILE` lists the missing btrparts for the
unprivileged `fetch-ids --want FILE`, which downloads exactly those and checks each against its
stored hash (`pull-ids` checks again before writing). A btrpart already in the download directory
with the right length isn't fetched again, so an interrupted download resumes.

The check is cheap: pulling hyprland 0.57.2 next to the 0.57.1 cache file, hashing the 503 reused
btrparts and writing the 144 new ones, took 0.02 s (old cache file in memory; 0.05 s from the
installed 0.57.1 files instead). btrfs has no way to
ask for a content hash instead: its data checksums are crc32c by default and cover 4 KiB of the
on-disk (compressed) bytes, readable only by a raw tree search as root; `BTRFS_IOC_ENCODED_READ`
skips decompression but still reads the data, and fits only extents btrpkg wrote itself; fs-verity
would need another hash scheme and read-only files.

### Reading installed files

btrfs isn't asked for anything here: an installed file is opened by its path, read and hashed like
any file; btrfs only comes in for the reflink.

1. Path and offset come from the new index: `chunk_files` maps each btrpart's image offset to
   (path, offset in file, data length), e.g. btrpart 37 → `ROOT/usr/bin/Hyprland`, offset
   4,718,592, 131,072 bytes (large files are consecutive 128 KiB btrparts). ROOT is what libalpm
   passes (`--installed /`).
2. `open(O_RDONLY | O_NOFOLLOW | O_NONBLOCK)` (no symlink at the last component, no hang on a
   FIFO), then `fstat`: a regular file, at least offset + data length long.
3. `pread` at the offset, zero-padded to the btrpart's length (only a file's last piece is shorter),
   SHA-256 compared with the btrpart's uncompressed hash from the signed index. Candidates are
   checked in parallel; `--plan` stops here.
4. The piece's whole 4 KiB blocks are reflinked (`FICLONERANGE`) from the same descriptor that was
   hashed to the file's place in the cache file, so a file replaced after the check can't slip
   in; nothing is written or compressed. A file's last bytes can't be reflinked (reflinks need
   4 KiB-aligned lengths except at end of file): the bytes already read are written with the tar
   header that follows them. Without reflink support the piece is compressed at level 12 and
   written as an encoded extent instead; still no download.

If stock pacman installed the old version on a `compress=zstd:3` mount, the cache file shares those
zstd:3 extents; the data is the same, only the on-disk compression differs, until a later version
downloads that data. Reading kernel-compressed files makes btrfs decompress them, which the times
above (files in memory) don't include.

### Moved files

When a new version's file isn't under the root at its path (renamed, or moved into a new versioned
directory like `/usr/lib/modules/VERSION/`), `moved_files` picks a file of the installed old
version to read instead: the old version's file list comes from pacman's local database
(`ROOT/var/lib/pacman/local/NAME-VERSION/files`, the entry whose `%NAME%` is the package's name);
a candidate is an existing regular file with the same size, else with the same file name, and among
several the one sharing the longest path suffix with the new path. It is only a guess: its ranges
are read back and checked like any installed file, so a wrong pick means a download. Files whose
btrparts all come from an older cache file are skipped (that lookup is by content and finds moved
data by itself). Without a local database entry (another `DBPath`, or the package installed some
other way) nothing changes.

Kernel updates, old version installed, no old cache file (`bench/moved-pull-bench.sh`; the
installed tree checked equal to the package file's):

| upgrade | before | with moved files |
|---|---|---|
| linux-omarchy-headers 7.2.15-3 → 4 (x86_64) | 86.5 MB | 48.5 MB (4,144 btrparts moved) |
| linux-omarchy 7.2.15-3 → 4 (x86_64) | 196.9 MB | 192.0 MB (43) |
| linux-omarchy-headers 7.3-76 → 77 (aarch64) | 42.6 MB | 3.3 MB (3,993) |
| linux-omarchy 7.3-76 → 77 (aarch64) | 194.5 MB | 159.3 MB (608) |

Through pacman on p14s (`pacman-btrpkg -Sw` with an empty cache directory; linux-omarchy-headers
7.2.15-2 installed by stock pacman, so its files are kernel-compressed): 7.2.15-4 shows 69.74 MiB
to download instead of 82.46 MiB, the `-Sw` taking 2.0 s instead of 1.5 s (reading the moved files
back from disk).

The table's numbers match what `bench/moved-files.py` finds reusable by content in the old version (38.0, 4.9,
39.3 and 35.1 MB), so the guess by size and name finds all of it here. Modules are signed with a
per-build key, so most of a kernel package changes anyway, and linux-omarchy itself is a smaller
download as its package file (see the size rule under "Client"). The whole pull from a local directory
took between 0.1 s less and 0.3 s more (stat of the old version's files and reading the moved data
back, against less to write).

## Repository workflow

A btrpkg repository is a pacman repository with three more things: an index beside each package
file, a directory of btrparts, and three lines per package in the database. Package files stay,
for stock pacman and for the fallbacks. `btrpkg repo-update DIR REPO` makes one from a directory
with package files and a database (`repo-add`'s, or an upstream one with `--db-in`):

| step | what happens |
|---|---|
| 1. check | every package file the database names and DIR has, unless its `PKGFILE.sha256sum` says it is done: SHA-256 against the database's `%SHA256SUM%`, OpenPGP signature with gpgv (`--gpg-keyring`; `--no-gpg` for one's own builds) |
| 2. convert | the tar is read once: files of up to 4 KiB go into the small-file blob, larger ones are cut into 128 KiB pieces and each piece compressed (zstd 12, all cores); identical files are stored once |
| 3. publish | btrparts into `pkg/xx/HASH`, skipping what is there (a piece whose data an index of the repositories sharing `pkg/` already names is reused, whatever its compressed bytes); one `syncfs`; then `NAME.btrpkg`, its signify signature (`--key`) and `PKGFILE.sha256sum` |
| 4. database | written last, atomically: every entry as it was, plus `btrpkg.id`, `btrpkg.size` and `btrpkg.parts` for the converted packages |

A package that fails a check or can't be converted keeps its plain entry (`--keep-going`), and
pacman installs it as usual. Clients only fetch what the database names, so a repository is usable
at every moment of an update.

Three ways to run it:

- **One's own packages:** `makebtrpkg` (in pacman-btrpkg, details in `packaging/README.md`) is
  makepkg that also converts what it built; with `BTRREPO` it runs `repo-add` and `repo-update`
  on the repository directory.
- **A mirror of an upstream repository** (`mirror/`, details in `mirror/README.md`):
  `mirror-all.sh` runs `repo-mirror.sh` for each line of `repos.conf` every 10 minutes (systemd
  user timer): upstream's database by conditional GET, the package files of the wanted packages
  (lists, plus what clients asked for and got a 404, learned from caddy's log), `repo-update
  --db-in`, then `btrpkg gc`. The mirror signs an index only after upstream's signature checked
  out. Packages it doesn't convert keep their plain entry and come from the next `Server`.
- **Cleanup:** `btrpkg gc PARTS` (e.g. `omarchy-mirror/pkg`): in every repository sharing the
  directory, keeps each package's current version, anything newer and one older (`--keep 2`),
  removes the other indexes and package files, then the btrparts no kept index names. Nothing
  younger than an hour goes; mirror locks are held.

Copying a repository (rsync, rclone, R2/S3): `pkg/` first, then indexes and package files, the
database last, deletions after it; commands in `mirror/README.md`.

What it takes, measured 2026-11-30 on the desktop (Ryzen 9 9950X, 32 threads, `--jobs 8`):

| | |
|---|---|
| converting Arch's core for x86_64 (201 packages, 702 MB of package files) | 8.2 s; it adds 23,259 btrparts (820 MB) and 201 indexes (19.9 MB) |
| the same run again, nothing new | 0.03 s |
| `omarchy-mirror` (x86_64 + aarch64, 244 package versions) | package files 4.63 GB, btrparts 3.35 GB in 87,826 files, indexes 0.05 GB |
| `arch-mirror` (core, extra, alarm, asahi-alarm; 1,946 package versions) | package files 6.89 GB, btrparts 6.54 GB in 179,890 files, indexes 0.12 GB |
| sharing in `pkg/` (between versions, architectures and repositories) | `arch-mirror`'s indexes name 8.85 GB of btrparts, stored as 6.54 GB (26% less); `omarchy-mirror`'s 4.59 GB, stored as 3.35 GB (27% less) |

## Repository layout

One package (gliff 0.4.3-1, x86_64) on the mirror:

```
omarchy-mirror/
├── version                                        repository format version: "0\n"
├── x86_64/
│   ├── omarchy.db                                 pacman database, btrpkg fields in %DATA%
│   ├── gliff-0.4.3-1-x86_64.pkg.tar.zst (+ .sig)  the package file: stock pacman, fallback
│   ├── gliff-0.4.3-1-x86_64.pkg.tar.zst.sha256sum "HASH  FILE": the package file this index came from
│   └── gliff-0.4.3-1-x86_64.btrpkg      (+ .sig)  the thin index, signify signature
├── aarch64/                                       the same layout
└── pkg/                                           btrparts, shared by x86_64 and aarch64 (NOCOMPRESS)
    └── 98/989335ddfc1e…                           a btrpart, named by the SHA-256 of its stored bytes
```

The database entry keeps every stock field and adds:

```
%DATA%
btrpkg.id=3f35d501…ebdc        SHA-256 of the index header (the package's ID)
btrpkg.size=6167277            index + all btrparts: a full download (the .pkg.tar.zst is 6,591,746)
btrpkg.parts=../pkg            where the btrparts are, relative to the repository URL
```

- The database doesn't name the index: for the package file `NAME.pkg.tar.EXT` (`%FILENAME%`) it
  is `NAME.btrpkg`, and the client's cache file is `NAME.pkg.tar`. A package published as an
  uncompressed `NAME.pkg.tar` therefore gets no btrpkg data (its cache file would have the
  package file's name).

- Btrpart names stay stable when the compressed bytes change (another zstd version, or the old
  level-19 btrparts):
  `convert` looks up each btrpart's unencoded hash in a map built from the indexes of the
  repositories sharing the btrparts directory and reuses the btrpart already stored for that data,
  after checking it.
- `btrpkg.parts` lets architectures (and Arch's `$repo/os/$arch` repositories, with
  `../../../pkg`) share one btrparts directory. Without the field it is `pkg` inside the
  repository (the ISO's offline repository).
- Publishing marks the btrparts directory NOCOMPRESS (btrparts are zstd frames already, or data
  that didn't compress) and writes `version` beside it.
- Thin indexes are not compressed as a whole: zstd 19 would save 2.5% of the mirror's 2,264
  indexes (the btrpart table is hashes, the other sections are zstd frames already).

## File forms

A package exists in two forms with the same index:

| form | where | layout |
|---|---|---|
| thin (index) | repository `NAME.btrpkg`, its btrparts in `pkg/xx/HASH` | header, btrpart table, entries, small-file blob |
| cache | pacman cache `NAME.pkg.tar` | an uncompressed tar: `.BTRPKG` (the index, byte for byte), `.BTRPKG.sig` (its signature, when there is one), then one member per entry of the package, in the package's order |

`btrpkg convert` writes a package file straight into a repository (index and btrparts); `pull` and
`pull-ids` make cache files from a repository.

The cache file is a tar any reader takes (`pacman -Qlp`, `pacman -U`, `bsdtar`, `paccache`):
pacman ignores the two members, like every root-level name that starts with a dot. What makes it
a btrpkg cache file is where the data sits:

- A large file's data starts on a 4 KiB boundary of the tar (its member carries a pax record,
  `BTRPKG.pad`, of the length that puts it there). Its whole 4 KiB blocks are its btrparts as
  stored, written as encoded extents; installing the file reflinks them.
- A file's last partial block is ordinary data, followed by the next member's header. A file's
  last btrpart is written with fewer blocks than it decodes to (`len` < `unencoded_len` of the
  encoded write): btrfs keeps the whole frame and reads only those blocks.
- Headers, small files and those last blocks are compressed on the client (zstd 3, like Omarchy's
  mounts) where that saves a block; a lone block between two large files stays as it is.
- The layout follows from the index and the signature alone, so a cache file is whole when it has
  exactly that layout's length (`store::open_cache`), and pacman-btrpkg compares every member with
  the index before it uses one. A cache file that fails is downloaded again.

Details: `src/cachetar.rs`, "Format (version 0)" below and `src/format.rs`.

## Trust

- The database's `btrpkg.id` is the SHA-256 of the index header; the header holds the SHA-256 of
  the btrpart table, entries and blob, and the table holds each btrpart's stored-bytes hash and
  unencoded hash. Each section is checked before the next is read, each btrpart before it is
  written.
- The index header is signed with signify (Ed25519; `NAME.btrpkg.sig`, kept in the cache file as
  its `.BTRPKG.sig` member). Keys: `/etc/btrpkg/keys`,
  `/usr/share/btrpkg/keys`. pacman-btrpkg checks it as `SigLevel` asks and records
  `btrpkg-validation=signify:KEYFILE`; `%VALIDATION%` says `sha256`.
- The mirror converts and signs a package only after its upstream OpenPGP signature (gpgv) and the
  database's SHA-256 checked out, so a client that trusts the mirror's key gets nothing upstream
  didn't sign.
- Local data (installed files, older cache files) is reused only after reading it back and checking
  its unencoded hash.
- A cache file is trusted for what its index says, not for being a tar: pacman-btrpkg checks the
  index against the database's ID (or, for `-U`, the signature), then every member's metadata and
  every small file's data against the index, and for `-U` every btrpart's data too. Stock pacman
  installing a cache file with `-U` does none of this (to it, it is an unsigned package file).

## Sync database: btrdb

`pacman -Sy` downloads a changed database whole: Arch's `extra.db` is 9 MB and changes about once
an hour. btrdb (prototype, `btrdb/`) publishes the same database as a thin index that names each
package's `desc` entry by the hash of a blob stored once, and a client that synced before
downloads, in one request, a patch of its index together with the blobs of the packages that
changed. The client rebuilds the plain `REPO.db` pacman reads, identical to upstream's.

```
btrdb/                                      (beside the btrpkg repositories; Arch core + extra)
├── version                                 "0\n"
├── x86_64/
│   ├── extra.btrdb                         the index, zstd (666 KB for 15,303 packages)
│   ├── extra.btrdb.sig                     signify signature over the decompressed index
│   ├── extra.btrdb.patch/<sha256 of old>   for each older index: the current index as a zstd patch
│   │                                       against it, then the desc blobs it lacks
│   └── extra.btrdb.history/<timestamp>     those older indexes, 7 days of them
└── db/xx/HASH                              desc blobs: zstd 19 with a trained dictionary, named by
                                            the SHA-256 of the stored bytes (NOCOMPRESS)
```

The index (version 0, little endian, zstd-compressed whole):

| part | contents |
|---|---|
| header (24 B) | `BTRDB\0\0\0`, version u16 = 0, flags u16 = 0, package count u32, timestamp u64 (the source database's) |
| entry | name, version, arch (each a u8 length and the bytes), SHA-256 of the desc blob, SHA-256 of the files blob (zeros: none) |

- Entries are sorted by name; readers reject anything unsorted, truncated or trailing, unsafe
  names and a missing desc.
- The dictionaries (`btrdb/dicts/desc-dict-v0.zst`, `files-dict-v0.zst`) belong to the format
  version and ship with the client: a new dictionary changes every blob. The desc dictionary
  makes the blobs 34% smaller; the files one gains 1.6%.
- A sync: the signature with `If-Modified-Since` (unchanged: one 304, 0 bytes); the patch for the
  client's index, applied and checked against the signature, with the new desc blobs behind it;
  without one (no index yet, older than 7 days, or a publish in between) the whole index and the
  missing blobs one request each. Every blob is checked against its hash; an index older than
  the client's is refused (a stale mirror, or a replayed one that still carries a valid
  signature), and the client keeps its database.
- Publishing: blobs, then for every index of the last 7 days a patch (zstd 12) followed by the
  blobs that index lacks, signature, index; about 5 s for extra. The desktop polls Arch's core and
  extra every minute (conditional GET through pacoloco, `btrpkg-btrdb.timer`) and publishes a
  changed one. Storage: the patches of 46 extra indexes (52 hours) took 10.1 MB.

What a sync of Arch's extra downloads (bytes):

| | btrdb | `pacman -Sy` |
|---|---:|---:|
| unchanged | 0 | 0 |
| one hour of changes (p14s, 14:30) | 3,017 (8 requests) | 9,056,280 |
| one hour of changes (p14s, 15:42) | 44,050 (76 requests) | 9,038,241 |
| 6 updates, 10:12 -> 13:07 (p14s) | 4,886 (signature 148, patch 370, 6 blobs) | 9,056,189 |
| 1 day behind (live mirror, 2026-11-26) | 204,924 (2 requests; one per blob before: 350) | 9,060,598 |
| 1 day behind (283 packages changed) | 150,422 | 9,056,280 |
| 7 days behind (1,674) | 1,000,013 | 9,056,280 |
| 31 days behind, whole index (5,738) | 3,914,025 | 9,056,280 |
| first sync | 9,043,854 | 9,056,189 |

Without the patch every sync would take the whole index too (another 666 KB). The 1, 7 and 31
days behind rows are Arch's archived snapshots against the index of 2026-11-24 13:07. A two-day
trial on p14s (2026-11-24 to 26, two copies of core and extra synced hourly and daily, 94 syncs)
received 742 KB where `pacman -Sy` took 381 MB, and every rebuilt database matched Arch's
(`bench/results/btrdb-trial-20261126.tsv`, HISTORY.md).

Not built: pacman reading the index directly (the client writes the tar pacman reads), the
`.files` databases in the trial, btrdb for the btrpkg repositories' own databases.

## Commands

`btrpkg` with no arguments prints the full usage. In short:

| | commands |
|---|---|
| package files | `convert`, `info`, `dump`, `keygen`, `sign` |
| client, by hand | `pull` (repository → cache file), `verify`, `cache-clean` |
| client, for pacman | `fetch-ids` (unprivileged network half), `pull-ids` (root half; `--plan`, `--fetch-via`) |
| repository | `convert` (package file → repository), `repo-update`, `gc` |

Trust options (`--id`, `--sig`, `--unverified`) and network options (`--http h1|h2|h3`,
`--cacert`) are in the usage text. A cache file unpacks with any tar reader
(`bsdtar -xpf NAME.pkg.tar -C ROOT`).

## Packages and CI

- `btrpkg-git` (`/usr/bin/btrpkg`) and `pacman-btrpkg`, built by
  `.github/workflows/packages.yml` for x86_64 and aarch64 on every push and published as the
  `[btrpkg]` repository: `Server = https://github.com/hegjon/btrpkg/releases/download/$arch`,
  `SigLevel = Optional` (unsigned for now).
- A machine joins with `packaging/use-btrpkg-repo.sh` (adds the section, refreshes only
  `btrpkg.db`). Local builds: `packaging/build.sh` (container), `packaging/build-local-toolchain.sh`.
- The pacman patches live on the `btrpkg` branch of `~/Work/pacman` and are exported to
  `libalpm/00*.patch`; the PKGBUILD applies all of them.

## Format (version 0)

The full description is at the top of `src/format.rs`; a worked example follows the tables. An
index is header, btrpart table, entries and small-file blob, in that order.

| part | contents |
|---|---|
| header (256 B) | `BTRPKG\0\0`, version 0, hash algorithm (1 = SHA-256), number of btrparts, image length, stored and uncompressed length of entries and blob, SHA-256 of the table, entries and blob, 64 reserved zero bytes, SHA-256 of the header (the package's ID, `btrpkg.id`; what the signature covers) |
| btrpart table | per btrpart 72 B: unencoded length (4 KiB multiple, ≤128 KiB), stored length, SHA-256 of the stored bytes, SHA-256 of the unencoded bytes. In image order without gaps: a btrpart's image offset is the sum of the unencoded lengths before it. Stored length = unencoded length means raw data (both hashes equal), a shorter one a zstd frame |
| entries | one zstd frame (level 19): kind, mode, uid, gid, mtime, size, data offset, small flag, path, link target, xattrs |
| small-file blob | one zstd frame (level 19): the contents of all small files |
| btrpart (repository `pkg/xx/HASH`) | a zstd frame with window ≤128 KiB, no checksum, no dictionary ID; or raw data |

The image is the large files' data, each file starting on a 4 KiB boundary and zero-padded to
one; it exists only as offsets (an entry's data offset, a btrpart's place) that tie files to
btrparts. The cache file holds the same data file by file inside a tar.

Reading checks each section before the next is read, so the btrpart table can be used (downloads
started) before the rest arrives. Readers also check what installing relies on: safe
relative paths, known entry kinds, file data inside the image or blob, btrparts that tile the
image. Lengths in the header are capped and nothing is allocated from them before the data has
arrived. Tests: `cargo test` (flipped bits and truncations of an index or a btrpart are rejected
and leave no files behind).

Converter rules:
- Files of 4096 bytes or less go in the blob.
- Identical file contents are stored once: one run of btrparts, in the cache file once per file
  (the further ones are reflinks of the first).
- Btrparts are zstd level 12, fixed (also for those `pull` makes from installed files): the
  highest level that decodes as fast as level 3 in btrfs on every lab machine; 13 is 5–10% slower
  and 15–19 about 20% slower, for 1–5% less size (`bench/results/zstd-level-read-20261122/`).
  Entries and blob are level 19 (metadata, read once).
- A btrpart stays raw when compressing it doesn't save at least one 4 KiB block.
- Root-level dotfiles (`.PKGINFO`, `.MTREE`, …) are kept in the entries and not installed.

### Example: gliff 0.4.3-1 (x86_64)

`btrpkg info` and `btrpkg dump` of the mirror's `gliff-0.4.3-1-x86_64.btrpkg` (converted when
btrparts were still level 19; at 12 its btrparts would take 6,637,445 B instead of 6,153,725):

```
header        256 B   131 btrparts, image 16,588,800 B, entries 406 B (1,773), blob 3,458 B (6,100),
                      hashes of table/entries/blob; header hash 3f35d501…ebdc = btrpkg.id, what .sig signs
btrpart table 9,432 B   131 × 72 B, e.g.  unencoded 131072  stored 20014  c9550014…  3927f6b1…
                      (the second btrpart: at image offset 12288, a zstd frame)
entries       406 B   25 entries: 13 files, 12 directories
blob          3,458 B the 7 small files (6,100 B)
index         13,552 B = 256 + 9,432 + 406 + 3,458
```

Entries (image offsets for large files, blob offsets for small ones):

```
file 644    11,885  image @ 0           .BUILDINFO
file 644       280  blob  @ 0           .INSTALL
file 644       894  blob  @ 280         .MTREE
file 644     1,003  blob  @ 1174        .PKGINFO
dir  755                                usr, usr/bin, … (12 directories)
file 755 5,081,704  image @ 12288       usr/bin/gliff
file 755 5,799,448  image @ 5,095,424   usr/bin/gliff-probe
file 755 5,663,832  image @ 10,895,360  usr/bin/gliff-server
file 644       251  blob  @ 2177        usr/share/applications/gliff.desktop
file 644     6,623  image @ 16,560,128  usr/share/doc/gliff/README.md
file 644    18,291  image @ 16,568,320  usr/share/doc/gliff/hardware-quirks.md
file 644     1,157  blob  @ 2428        usr/share/icons/hicolor/scalable/apps/gliff.svg
file 644     1,072  blob  @ 3585        usr/share/licenses/gliff/LICENSE
file 644     1,443  blob  @ 4657        usr/share/licenses/gliff/NOTICE
```

- Large files start on 4 KiB boundaries of the image: gliff ends at 5,093,992, so gliff-probe
  starts at 5,095,424. Each is cut into btrparts of up to 128 KiB (all 131 of gliff's are zstd:
  16.6 MB of data stored as 6.15 MB).
- Root-level dotfiles (`.PKGINFO`, `.MTREE`, `.BUILDINFO`) are kept for pacman, not installed.

This package in the repository and in the cache:

```
thin (repository)  [index]                                                      13,552 B
btrparts           131 files, 6,153,725 B: a full download is 6,167,277 B = btrpkg.size
cache (pacman)     gliff-0.4.3-1-x86_64.pkg.tar                             16,633,856 B
```

The cache file's members, each with the offset where its data starts:

```
       512  .BTRPKG                  13,552 B, the index
    16,384  .BUILDINFO               11,885 B   (large: on a 4 KiB boundary)
    29,184  .INSTALL                 280 B      (small: right after its header)
    30,208  .MTREE
    31,744  .PKGINFO
            usr/, usr/bin/
    36,864  usr/bin/gliff            5,081,704 B = 1,240 blocks + 2,664 bytes
 5,124,096  usr/bin/gliff-probe      5,799,448 B
10,928,128  usr/bin/gliff-server     5,663,832 B
            …
16,631,296  usr/share/licenses/gliff/NOTICE
            zeros to 16,633,856
```

The package's own uncompressed tar is 16,609,280 B; the cache file is 24,576 B longer (the index
and the padding in front of six large files). Each btrpart sits at its file's place as a
compressed extent (`BTRFS_IOC_ENCODED_WRITE`): the file reads as 16.6 MB of plain data and takes
about 6.2 MB on disk. Installing `usr/bin/gliff` reflinks 1,240 blocks (5,079,040 bytes) from
offset 36,864, sharing those extents, and copies the last 2,664 bytes.

## Tests

- `cargo test`: 24 tests (format: bit flips and truncations rejected; convert and pull, the
  cache file read back with a tar reader and unpacked with bsdtar; reuse from cache files,
  installed files and across compressor changes; repo-update; gc). Two need btrfs and skip
  elsewhere; run as root on btrfs they also cover the encoded writes.
- libalpm: `meson test -C build pacman:btrpkg` (104 subtests on a real index, its cache file,
  crafted indexes and damaged cache files), pacman's own suite, and `test/btrpkg/e2e.sh` (no
  root: real packages installed as cache files and as package files into two roots that must be
  identical, reflinks, `-U`, a cut and a changed cache file, `-Sc`, the size rule; 32 checks).
- On a lab client, as root: `bench/pacman-robust.sh` (sandbox roles, resume, dead and corrupt
  servers, DisableSandbox, fallbacks including the size rule, `-Sc`; each target is counted as
  a cache file or a package file), `bench/pacman-gaps-test.sh NAME` (`-U`, signatures,
  validation records), `bench/plan-count.sh` (each btrpkg step runs once).
- Clients: `bench/btrparts-client-check.sh` (throwaway dbpath download), `bench/scratch-root-compare.sh`
  (stock vs btrpkg into scratch roots, compared file by file).
- btrdb prototype: `python3 btrdb/test_btrdb.py` (index rejection, publish + sync over HTTP,
  tampered blob and index).

## Open decisions and known gaps

- **Signing and publishing** (needs Jonny): a real signify key and keyring package, signed `[btrpkg]`
  packages, where an Omarchy btrpkg repository would be published (R2/S3), database signing.
- **p14s daily trial**: how it should update unattended (`omarchy update` needs sudo).
- **ISO**: the `btrpkg` branch of omarchy-iso is ready but unbuilt (the build formats loop images,
  which the agent doesn't run; or a fork's CI).
- **Left for later**: one multi-server source for fetch-ids and pull-ids; committing per package
  so one bad package doesn't send its repository to package files; splitting `store::pull_many`;
  one fork/exec helper in libalpm.
- **Not run with the tar cache file yet**: the lab scripts above (they need a client, as root:
  encoded writes through pacman, the download sandbox, a signed sync) and the lab's comparison
  of device writes and install time ("What it saves").
- A first install gets Arch's packages as package files (the size rule), so `pacstrap-btrpkg`
  no longer writes less than pacstrap for them; whether the rule should give way there is open.
- Code identifiers still say "chunk" for btrpart.
