#!/bin/bash
#
# pacman-btrpkg's -U of btrpkg cache files (NAME.pkg.tar) and its validation record, on a lab
# machine (root).
#
#   pacman-gaps-test.sh CACHEFILE.pkg.tar | NAME
#
# NAME: the package's current version from the sync databases, installed through btrpkg first if
# another version is installed (its cache file then is the input).
# CACHEFILE: a cache file whose package is installed at that version (the tests reinstall it); the
# signature it carries (its .BTRPKG.sig member) is by a key in /etc/btrpkg/keys.
# PACBTR: the pacman under test (default: /usr/bin/pacman-btrpkg). Its config needs BtrPkgHelper.
set -uo pipefail
P=$1
PACBTR=${PACBTR:-/usr/bin/pacman-btrpkg}
if [[ $P != */* ]]; then
  f=$($PACBTR -Sp --print-format %f "$P") || exit 1
  [[ $(pacman -Q "$P" 2>/dev/null | cut -d' ' -f2) == "$($PACBTR -Sp --print-format %v "$P")" ]] ||
    $PACBTR -S --noconfirm "$P" >/dev/null 2>&1
  P=/var/cache/pacman/pkg/${f%.pkg.tar.*}.pkg.tar
fi
W=/var/tmp/btrpkg-gaps
name=$(basename "$P" | sed -E 's/-[^-]+-[^-]+-[^-]+\.pkg\.tar$//')
desc() { cat /var/lib/pacman/local/"$1"-[0-9]*/desc; }
field() { desc "$1" | awk -v f="%$2%" '$0 == f { on = 1; next } /^$/ { on = 0 } on' | paste -sd' '; }
pass=0 fail=0
ok() { echo "ok   - $*"; pass=$((pass + 1)); }
bad() { echo "FAIL - $*"; fail=$((fail + 1)); }
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }

# not in the cache (another test's cleanup may have removed it): download it again, as btrpkg
[[ -e $P ]] || $PACBTR -Sw --noconfirm "$name" >/dev/null 2>&1
[[ -e $P ]] || { echo "FAIL - no input: $P"; exit 1; }
bsdtar -tf "$P" .BTRPKG.sig >/dev/null 2>&1 || { echo "FAIL - $P carries no signature (.BTRPKG.sig)"; exit 1; }
rm -rf "$W"; mkdir -p "$W"/{signed,nosig,bad,badsig,fake/usr/share/btrgaps-fake}
f=$(basename "$P")
cp "$P" "$W/signed/"
# variants of the cache file: without its signature member, with a signature that doesn't verify
# (one changed base64 character), and with one byte of a large file's data changed
python3 - "$P" "$W/nosig/$f" "$W/badsig/$f" "$W/bad/$f" <<'PY'
import sys, tarfile
src, nosig, badsig, bad = sys.argv[1:5]
b = bytearray(open(src, "rb").read())
t = tarfile.open(src)
sig = t.getmember(".BTRPKG.sig")
end = sig.offset_data + (sig.size + 511) // 512 * 512
open(nosig, "wb").write(b[:sig.offset] + b[end:])
c = bytearray(b)
line2 = sig.offset_data + bytes(b[sig.offset_data:sig.offset_data + sig.size]).index(b"\n") + 1
c[line2 + 20] = ord("A") if c[line2 + 20] != ord("A") else ord("B")
open(badsig, "wb").write(c)
big = next(m for m in t if m.isreg() and m.size > 8192 and not m.name.startswith("."))
d = bytearray(b)
d[big.offset_data + 100] ^= 1
open(bad, "wb").write(d)
PY

echo "== -U with its signify signature"
out=$($PACBTR -U --noconfirm "$W/signed/$f" 2>&1); rc=$?
check "-U of a signed cache file succeeds (rc $rc)" test $rc = 0
check "no GPGME involvement" bash -c "! grep -qi gpgme <<<\"\$1\"" _ "$out"
check "%VALIDATION% is none, not pgp: '$(field "$name" VALIDATION)'" test "$(field "$name" VALIDATION)" = none
check "%XDATA% records the signer: '$(field "$name" XDATA)'" bash -c "grep -q 'btrpkg-validation=signify:' <<<\"\$1\"" _ "$(field "$name" XDATA)"
q=$(/usr/bin/pacman -Qi "$name" 2>&1)
check "stock pacman reads it without a warning" bash -c "! grep -qi warning <<<\"\$1\"" _ "$q"
echo "   stock -Qi: $(grep -E '^(Validated By|Extended Data)' <<<"$q" | tr -s ' ' | paste -sd'|')"
q=$($PACBTR -Qip "$W/signed/$f" 2>&1)
check "-Qip: no GPGME error" bash -c "! grep -qi gpgme <<<\"\$1\"" _ "$q"
check "stock pacman -Qip reads the cache file" bash -c "/usr/bin/pacman -Qip \"\$1\" 2>&1 | grep -q \"^Name *: \$2\$\"" _ "$W/signed/$f" "$name"

echo "== -U without a signature (LocalFileSigLevel = Optional)"
$PACBTR -U --noconfirm "$W/nosig/$f" >/dev/null 2>&1; rc=$?
check "installs (rc $rc)" test $rc = 0
check "validation none, no signer record: '$(field "$name" XDATA)'" bash -c "test \"\$1\" = none && ! grep -q btrpkg-validation <<<\"\$2\"" _ "$(field "$name" VALIDATION)" "$(field "$name" XDATA)"

echo "== -U without a signature, LocalFileSigLevel = Required"
sed 's/^LocalFileSigLevel.*/LocalFileSigLevel = Required/' /etc/pacman.conf > "$W/required.conf"
grep -q '^BtrPkgHelper' "$W/required.conf" || sed -i '/^\[options\]/a BtrPkgHelper = /usr/bin/btrpkg' "$W/required.conf"
out=$($PACBTR --config "$W/required.conf" -U --noconfirm "$W/nosig/$f" 2>&1); rc=$?
check "refused (rc $rc): $(tail -1 <<<"$out")" test $rc != 0

echo "== -U with a signature that doesn't verify"
out=$($PACBTR -U --noconfirm "$W/badsig/$f" 2>&1); rc=$?
check "refused (rc $rc): $(grep -m1 -i signature <<<"$out")" test $rc != 0

echo "== -U of a file whose data was changed"
out=$($PACBTR -U --noconfirm "$W/bad/$f" 2>&1); rc=$?
check "refused (rc $rc): $(grep -m1 -iE 'match|error' <<<"$out")" test $rc != 0

echo "== a package's own .PKGINFO can't claim a signature"
printf '%s\n' 'pkgname = btrgaps-fake' 'pkgbase = btrgaps-fake' 'pkgver = 1-1' 'pkgdesc = btrpkg gaps test' \
  'url = https://example.org' 'builddate = 1' 'packager = test' 'size = 2' 'arch = any' 'license = none' \
  'xdata = pkgtype=pkg' 'xdata = btrpkg-validation=signify:fake.pub' > "$W/fake/.PKGINFO"
echo x > "$W/fake/usr/share/btrgaps-fake/x"
(cd "$W/fake" && bsdtar --zstd -cf ../btrgaps-fake-1-1-any.pkg.tar.zst .PKGINFO usr)
$PACBTR -U --noconfirm "$W/btrgaps-fake-1-1-any.pkg.tar.zst" >/dev/null 2>&1
check "the claim is dropped: '$(field btrgaps-fake XDATA)'" bash -c "! grep -q btrpkg-validation <<<\"\$1\"" _ "$(field btrgaps-fake XDATA)"
$PACBTR -R --noconfirm btrgaps-fake >/dev/null 2>&1

echo "== -S from the repository (the cache file with its signature inside)"
$PACBTR -S --noconfirm "$name" >/dev/null 2>&1; rc=$?
check "reinstalls (rc $rc)" test $rc = 0
check "%VALIDATION% is sha256 only: '$(field "$name" VALIDATION)'" test "$(field "$name" VALIDATION)" = sha256
check "%XDATA% records the signer: '$(field "$name" XDATA)'" bash -c "grep -q 'btrpkg-validation=signify:btrpkg-test.pub' <<<\"\$1\"" _ "$(field "$name" XDATA)"
check "files intact: $(/usr/bin/pacman -Qkk "$name" 2>&1 | tail -1)" bash -c "/usr/bin/pacman -Qkk \"\$1\" 2>&1 | tail -1 | grep -q ' 0 altered'" _ "$name"
rm -rf "$W"
echo "passed $pass, failed $fail"
[[ $fail == 0 ]]
