#!/bin/bash
# Our own grommunio-admin-api build: the packaged one refuses a 6th active mailbox ("License user limit exceeded",
# only in orm/users.py; gromox itself has no limit). Rebuild the installed .deb (AGPL, pure Python) without those
# checks as <version>+ludius1 and hold it, so an upgrade cannot bring the cap back. Idempotent; prints "changed".
set -euo pipefail
PKG=grommunio-admin-api
FILE=/usr/share/grommunio-admin-api/orm/users.py
ver=$(dpkg-query -W -f '${Version}' "$PKG")
if [[ $ver == *+ludius* ]] && [[ $(dpkg-query -W -f '${Status}' "$PKG") == *" installed" ]] && ! grep -q 'License user limit exceeded' "$FILE"; then
  exit 0
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
# The installed version's .deb only (cached, else downloaded); the range is offline, so the download is time-boxed
# and a miss falls through to repacking the installed files.
deb=$(ls /var/cache/apt/archives/${PKG}_"${ver//:/%3a}"_*.deb 2>/dev/null | head -1 || true)
if [[ -z $deb ]] && timeout 60 apt-get download "$PKG=$ver" >/dev/null 2>&1; then
  deb=$(ls ./${PKG}_*.deb | head -1)
fi
if [[ -n $deb ]]; then
  dpkg-deb -R "$deb" pkg
else
  # offline (the range has no uplink): rebuild the package from the installed files, like dpkg-repack
  mkdir -p pkg/DEBIAN
  dpkg-query -L "$PKG" | while read -r f; do
    # directories too: dpkg removes an owned empty directory the new package lacks (the postinst chowns
    # /etc/grommunio-admin-common/license, so losing it fails the install)
    if [[ -d $f && ! -L $f ]]; then
      mkdir -p "pkg$f"
      chmod --reference="$f" "pkg$f"
    elif [[ -e $f || -L $f ]]; then
      mkdir -p "pkg$(dirname "$f")"
      cp -a "$f" "pkg$f"
    fi
  done
  # installed-state fields (and the multi-line Conffiles list) are not control fields
  dpkg-query -s "$PKG" | awk '/^[^ ]/{skip = ($0 ~ /^(Status|Installed-Size|Config-Version|Conffiles):/)} !skip' > pkg/DEBIAN/control
  for s in preinst postinst prerm postrm conffiles triggers; do
    if [[ -f /var/lib/dpkg/info/$PKG.$s ]]; then cp -a "/var/lib/dpkg/info/$PKG.$s" "pkg/DEBIAN/$s"; fi
  done
  touch pkg/DEBIAN/md5sums
fi
python3 - pkg${FILE} <<'EOF'
import re, sys
p = sys.argv[1]
s = open(p).read()
# drop each `if ... getLicense().users:` block whose body is the licence refusal
s, n = re.subn(r'^[ \t]*if [^\n]*getLicense\(\)\.users:\n[ \t]*(?:return |raise ValueError\()"License user limit exceeded"\)?\n', '', s, flags=re.M)
assert n == 3, f"expected 3 licence checks, found {n}: the package changed, update this script"
assert "License user limit exceeded" not in s
open(p, "w").write(s)
EOF
base=$(sed -n 's/^Version: //p' pkg/DEBIAN/control)
sed -i "s/^Version: .*/Version: ${base%%+ludius*}+ludius1/" pkg/DEBIAN/control
# conffiles md5sums would list the old users.py hash
if [[ -f pkg/DEBIAN/md5sums ]]; then
  (cd pkg && find . -path ./DEBIAN -prune -o -type f -print | sed 's|^\./||' | sort | xargs md5sum > DEBIAN/md5sums)
fi
dpkg-deb -b pkg "$PKG-ludius.deb" >/dev/null
DEBIAN_FRONTEND=noninteractive dpkg -i --force-confold "$PKG-ludius.deb" >/dev/null
apt-mark hold "$PKG" >/dev/null
if grep -q 'License user limit exceeded' "$FILE"; then
  echo "grommunio-uncap: the cap is still in $FILE" >&2
  exit 1
fi
systemctl try-restart grommunio-admin-api.service grommunio-admin-api.socket 2>/dev/null || true
echo changed
