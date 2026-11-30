# libalpm patches

pacman branch `btrpkg`, based on `54d94116` (Arch's pacman 7.1.0.r9 build), as `git format-patch`
files. Apply with `git am` on that commit of https://gitlab.archlinux.org/pacman/pacman.

1. `libalpm: read btrpkg indexes and their signatures`: `lib/libalpm/btrpkg.c` parses and checks
   a version 0 index with the same checks and verdicts as `src/format.rs`, and verifies the
   signify signature (Ed25519 through OpenSSL). `test/btrpkg` (`meson test -C build btrpkg`):
   subtests on committed fixtures (a real index and signature, every bit flip and cut, crafted
   indexes from `bench/craft_indexes.py`; `test/btrpkg/make-fixtures.sh` makes them again).

2. `libalpm: install btrpkg packages from sync repositories`: with `BtrPkgHelper` set in
   pacman.conf (e.g. `BtrPkgHelper = /usr/bin/btrpkg`) and the cache directory on btrfs, sync
   targets whose database entry has `btrpkg.id` in `%DATA%` are downloaded as cache files
   by `btrpkg pull-ids` (one download queue per repository, data reused from the
   installed versions), validated by header ID (instead of `%SHA256SUM%`) and signify signature
   (instead of OpenPGP, keys in `/etc/btrpkg/keys`, `/usr/share/btrpkg/keys`), and extracted by
   pacman's usual code, except that large files are reflinked from the cache file (new file next
   to the target, owner, mode, xattrs, mtime, rename). Without `BtrPkgHelper` nothing changes.
   (The cache file's form, and how libalpm reads it: patch 14.)

3. `libalpm: btrpkg downloads in pacman's sandbox, with real sizes and progress`: the download
   is split in two processes. `btrpkg fetch-ids` (network) runs as `DownloadUser` under pacman's
   seccomp filter and its own Landlock ruleset (read anywhere, write only to
   `CACHEDIR/download-btrpkg/`, execute nothing); `btrpkg pull-ids` (root, no network) checks
   every index against the database's ID, reuses data from the installed versions and older
   cache files (read back and hashed), names the chunks still missing, and assembles the cache
   files when fetch-ids has them. Root reads the download directory only through
   `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)`, regular files only, and never writes there.
   CacheServer entries are tried before Server entries; whatever one server lacks or delivers
   damaged is asked from the next. An interrupted download keeps the directory and the next run
   fetches only the rest; `-Sc`/`-Scc` remove the leftovers. In `_alpm_sync_prepare` the
   indexes are fetched and `pull-ids --plan` reports what is really missing, so the transaction
   summary and the download-space check show the real download size; fetch-ids' progress lines
   become pacman's download callbacks (progress bars).

4. `libalpm: btrpkg: use a package file that is already in the cache`: a `.pkg.tar.*` file in a
   cache directory wins over a btrpkg download (offline mirrors such as the Omarchy ISO's).

5. `libalpm: btrpkg: one root process when downloads aren't sandboxed`: without a download user
   (DisableSandbox, and pacstrap always disables the sandbox) one root `pull-ids` per server
   fetches straight into the cache files, without the download directory's second write.

6. `libalpm: btrpkg: pacman -U of .pkg.btr, -Sp without btrpkg, signify not recorded as pgp`:
   - `pacman -U` of a cache file (and `-Qp`): its signature is signify, checked against the
     btrpkg keys as `LocalFileSigLevel` asks, never handed to GPGME. Every chunk's data is
     checked against the index first: a cache file pull-ids didn't assemble has had no other
     check.
   - A transaction that only prints (`NOLOCK`, which `pacman -Sp` sets) doesn't select or plan
     btrpkg downloads: it shows the repository's file names and sizes, as stock pacman does, with
     no network I/O, as root or not.
   - The signify check is recorded as extended data, `btrpkg-validation=signify:KEYFILE`
     (`pacman -Qii` shows it), and `%VALIDATION%` says `sha256` (the header-ID check), not
     `pgp`. A new `%VALIDATION%` token would make the stock pacman that shares the local
     database warn about every such package. A `btrpkg-validation` entry in a package's own
     `.PKGINFO` is dropped, so a package can't claim a check it didn't get.

7. `libalpm: btrpkg: btrparts where the database says (btrpkg.parts)`: the helpers get `--parts`
   from the database's `btrpkg.parts` (default `pkg`), so several repositories can share one
   btrparts directory (`../pkg`, `../../../pkg`). A value that isn't a plain relative
   path makes the package's btrpkg data unusable. Downloads are grouped per repository and
   btrparts path.

8. `libalpm: btrpkg: fall back to the package file`: a package no server has an index for
   (`fetch-ids --index-only --skip-missing` leaves it out) is downloaded as its `.pkg.tar.*`,
   checked by sha256sum and OpenPGP like any package; so is every package of a repository whose
   btrpkg download fails. Planning does the first part, so the summary shows the real sizes. Only
   a broken download directory still fails the transaction.

9. `libalpm: btrpkg: plan each package once`: `_alpm_sync_load` planned the targets again after
   `_alpm_sync_prepare` (a second `fetch-ids --index-only` and `pull-ids --plan` per repository,
   hashing all reusable local data again).

10. `libalpm: btrpkg: the index is NAME.btrpkg next to the package file`: the repository's thin
    index is `NAME.btrpkg` beside `NAME.pkg.tar.zst`, and the download directory between
    fetch-ids and pull-ids holds `NAME.btrpkg`. (Since patch 14 the name comes from
    `%FILENAME%`.)
11. `makepkg: also convert the packages to btrpkg (installed as makebtrpkg)`: not libalpm; see
    `packaging/README.md` (makebtrpkg).
12. `libalpm: btrpkg: the package file when it is the smaller download`: after `pull-ids --plan`,
    a target whose planned btrpkg download (missing btrparts plus the index) is larger than the
    package file's `%CSIZE%` goes back to the package file (kernels: modules are `.ko.zst`).
    `btr_select` skips it when `_alpm_sync_load` selects again (the mark stays on the sync
    package for the handle's lifetime); its index and an empty download directory are removed.
    `pacman --debug` logs each such choice with both sizes.
13. `libalpm: btrpkg: download a damaged cache file again`: a cache file already in a cache
    directory (an earlier `-Sw`, a transaction that stopped after its download) is used only
    when its header ID is the database's and it checks out (patch 14: every member against the
    index); one that doesn't is removed and downloaded again (one that can't be removed sends
    the package to its package file).
14. `libalpm: btrpkg: the cache file is a tar, named after the package file`:
    - The cache file is `NAME.pkg.tar`, an uncompressed tar with the index as its first member
      `.BTRPKG` and the signify signature as `.BTRPKG.sig` (no `.sig` file beside it).
      `btrstream.c`, which made a tar stream from the index for pacman's archive code, is gone:
      `_alpm_open_archive` opens the cache file like any package file.
    - `btrcache.c` checks a cache file against its index before it is used: the index member
      (header ID, nothing after it), then exactly one member per entry, in the index's order, with
      its path, type, mode, owner, mtime, size, link target and xattrs, every small file's data,
      every large file's data on a 4 KiB boundary, and the archive's end where btrpkg puts it.
      A member libarchive warns about fails too (pacman's extraction loop would take it for the
      end of the package). For `pacman -U` and `-Qp` the data of every large file is hashed as
      well, btrpart by btrpart, read at the offsets the install reflinks.
    - Installing reflinks a large file's whole 4 KiB blocks from the tar (the member's data
      offset is `archive_filter_bytes()` after its header) and copies the rest of its last block,
      which the next tar header follows.
    - A btrpart table entry is 72 bytes (two lengths, two hashes; image offset and compression
      are derived). The reader also refuses what a cache file can't hold: a large file whose data
      doesn't start a btrpart, an entry named `.BTRPKG` or `.BTRPKG.sig`, an xattr name with `=`.
    - The database has no `btrpkg.index`: for `%FILENAME%` `NAME.pkg.tar.EXT` the index is
      `NAME.btrpkg` and the cache file `NAME.pkg.tar`. A package published as an uncompressed
      `NAME.pkg.tar` comes as its package file, and `makebtrpkg` doesn't convert one.
    - `pacman -Sc` also removes the `NAME.pkg.btr` files of the cache-file form before.
    - 104 subtests: the fixtures are made from dbus-broker-units 37-3, with a cache file and 17
      damaged copies of it (`test/btrpkg/craft_cache_tars.py`).

How it was checked:
- `test/btrpkg/e2e.sh` (no root: fakeroot, a local repository of real packages plus one with
  every kind of entry, on btrfs): the build's pacman installs them as cache files and the
  system's pacman as package files; the two roots must be identical (type, mode, owner, size,
  mtime, xattrs, sha256, database entries), every large file must share its extents with the
  cache, and `-U` (also in the C locale), a changed data byte, a cut cache file, `-Sc` and the
  size rule are exercised. Stock pacman reads the cache files with `-Qip` and `-Qlp` like their
  package files. 32 checks.
- `bench/lab-pacman-e2e.sh` on p14s (live system, reset by snapper between runs): stock pacman
  and patched pacman install the same targets; the manifests of every installed file (type,
  mode, owner, size, mtime, xattrs, sha256) and the local database entries must be identical.
  Upgrades and reinstalls with install scripts, and `bench/make-e2e-pkgs.sh`'s package: backup
  files with and without a local change (`.pacnew` in both), a large file with a
  `security.capability` xattr, a hardlink, a symlink.
- pacman's own test suite: the same 19 failures as unpatched `54d94116` on this machine
  (environment), plus the new `btrpkg` test.

Known gaps: libalpm changes the sync package's file name in place, which a long-running libalpm
client would see after the transaction; `-Sp` URLs are the repository's `.pkg.tar.*` ones, which a
btrpkg-only server (the ISO's offline mirror) doesn't have; the btrpart data of a cache file
already there isn't hashed again before an install (pull-ids checked it when it wrote the file,
and btrfs's data checksums guard it on disk); the check of a cache file compares what a tar
reader sees, not the tar's padding bytes or pax records it doesn't know; a file in the cache
directory named like a package's cache file that isn't one is removed as unusable; a package
with a root member `.BTRPKG.sig` can't be converted.

On p14s, after each release: `bench/pacman-gaps-test.sh NAME` (patch 6, 16 checks),
`bench/pacman-robust.sh` (patches 3, 5, 8: sandbox roles, resume, failover, fallbacks, `-Sc`; 12
checks), `bench/plan-count.sh` (patch 9). Check first that the installed libalpm has the new
patch: pacman-btrpkg 8 was built without patch 10 (the PKGBUILD's patch glob missed `0010`).

Cross-checks run against this repo's reader (see PLAN, iteration 2 milestone 2): `btrpkg dump`
and `btrdump` print identical text for all 384 real indexes (51 in the omarchy test repo, 18 in
btrtest, the 315 set), the 315 transports' chunks pass `btr_check_chunk`, and 9,000 indexes from
`bench/fuzz_entries.py` get the same verdict and output, with no ASan/UBSan reports.
