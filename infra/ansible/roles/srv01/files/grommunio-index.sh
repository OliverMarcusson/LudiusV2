#!/bin/bash
# Refresh apt's index, grommunio included. The grommunio CDN can serve a cached Packages.gz older than its
# InRelease ("File has unexpected size ... Mirror sync in progress?", 2026-12-17); then seed the grommunio index
# from a signature-checked InRelease and a cache-busted Packages.gz that matches its SHA256. Shared by the srv01
# role and infra/hyperv/provision-srv.ps1 (inlined there).
set -euo pipefail
if apt-get -qq update; then exit 0; fi
echo 'apt-get update failed: seeding the grommunio index from a verified copy' >&2
BASE=https://download.grommunio.com/community/Debian_13/dists/Debian_13
KEY=/usr/share/keyrings/download.grommunio.com.gpg
LIST=/var/lib/apt/lists/download.grommunio.com_community_Debian%5f13_dists_Debian%5f13
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
NC="nocache=$(date +%s)"
curl -fsSL "$BASE/InRelease?$NC" -o "$T/InRelease"
# Only the signed part counts: hashes come from gpgv's output, never from the raw file.
gpgv --keyring "$KEY" --output "$T/Release" "$T/InRelease" 2>/dev/null || { echo 'grommunio InRelease: bad signature' >&2; exit 1; }
# shortcut: amd64 only (every range VM is), add the arch to the path if that changes.
SUM=$(awk '/^SHA256:/{f=1; next} /^[^ ]/{f=0} f && $3 == "main/binary-amd64/Packages.gz" {print $1}' "$T/Release")
[ -n "$SUM" ] || { echo 'grommunio InRelease: no Packages.gz hash' >&2; exit 1; }
curl -fsSL "$BASE/main/binary-amd64/Packages.gz?$NC" -o "$T/Packages.gz"
echo "$SUM  $T/Packages.gz" | sha256sum -c --quiet - || { echo 'grommunio Packages.gz: hash mismatch' >&2; exit 1; }
gunzip -c "$T/Packages.gz" >"${LIST}_main_binary-amd64_Packages"
cp "$T/InRelease" "${LIST}_InRelease"
grep -q 'Candidate: [0-9]' <<<"$(apt-cache policy gromox)" || { echo 'grommunio index seeded but gromox has no candidate' >&2; exit 1; }
