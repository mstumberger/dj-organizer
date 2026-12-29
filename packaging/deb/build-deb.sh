#!/usr/bin/env bash
# Build the .deb from the already built Linux x86_64 programs. Nothing is compiled here.
# Usage: packaging/deb/build-deb.sh <folder with the three programs> [output folder]
set -euo pipefail
export LC_ALL=C
umask 022

if [[ $# -lt 1 || $# -gt 2 ]]; then
    echo "usage: $0 <folder with the three programs> [output folder]" >&2
    exit 2
fi

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd -- "$here/../.." && pwd)
from=$1
out_dir=${2:-$repo/target/deb}
name=dj-organizer
# dj-organizer looks for dj-organizer-cdj beside itself, so all three go into /usr/bin.
programs=(dj-organizer dj-organizer-desktop dj-organizer-cdj)

fail() { echo "$*" >&2; exit 1; }

for program in "${programs[@]}"; do
    file=$from/$program
    [[ -f $file ]] || fail "not a file: $file"
    # ELF magic, then e_machine 0x3e (x86-64)
    [[ $(head -c 4 -- "$file" | tail -c 3) == ELF && $(od -An -tx1 -j18 -N2 -- "$file" | tr -d ' \n') == 3e00 ]] ||
        fail "not an x86-64 ELF program: $file"
done

version=$(sed -n '/^\[workspace\.package\]/,/^$/s/^version *= *"\([^"]*\)".*/\1/p' "$repo/Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "no version in Cargo.toml"
bridge=$(sed -n '/^\[package\]/,/^$/s/^version *= *"\([^"]*\)".*/\1/p' "$repo/bridge/Cargo.toml")
[[ $bridge == "$version" ]] || fail "bridge/Cargo.toml says version $bridge, Cargo.toml $version"

stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
chmod 0755 "$stage"
root=$stage/root
mkdir -p "$root/DEBIAN" "$root/usr/share/$name" "$root/usr/share/doc/$name"
chmod 0755 "$root"

for program in "${programs[@]}"; do
    install -D -m 0755 -- "$from/$program" "$root/usr/bin/$program"
done

# Every icon goes to the folder of its size, which stands in the head of the file.
for png in "$repo"/apps/desktop/icons/*.png; do
    [[ $(od -An -tx1 -N8 -- "$png" | tr -d ' \n') == 89504e470d0a1a0a ]] || fail "not a PNG file: $png"
    read -r width height < <(od -An -tu4 --endian=big -j16 -N8 -- "$png")
    [[ $width == "$height" ]] || fail "not a square icon: $png"
    install -D -m 0644 -- "$png" "$root/usr/share/icons/hicolor/${width}x$height/apps/$name.png"
done

# Not in /usr/share/applications: the menu item is optional, postinst copies it there.
install -m 0644 -- "$here/$name.desktop" "$root/usr/share/$name/$name.desktop"

{
    cat <<COPYRIGHT
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: dj-organizer
Source: https://github.com/mstumberger/dj-organizer

Files: *
Copyright: 2026 Marko Stumberger
License: All-rights-reserved
 All rights reserved.

Files: usr/bin/dj-organizer-cdj
Copyright: 2026 Marko Stumberger
           DJ USB Tkit contributors
License: AGPL-3.0-or-later
Comment:
 This is a separate program. Its complete source is the folder bridge/ of
 https://github.com/mstumberger/dj-organizer/tree/v$version/bridge
 It contains DJ USB Tkit, whose source is at the address and version named in
 bridge/Cargo.toml: https://github.com/haivala/dj-usb-tkit

License: AGPL-3.0-or-later
COPYRIGHT
    # The full text, as the copyright format wants it: indented, with a dot on empty lines.
    sed 's/[[:space:]]*$//; s/^$/./; s/^/ /' "$repo/bridge/LICENSE"
} > "$root/usr/share/doc/$name/copyright"

for script in config postinst postrm; do
    install -m 0755 -- "$here/$script" "$root/DEBIAN/$script"
done
install -m 0644 -- "$here/templates" "$root/DEBIAN/templates"

# What the programs are linked with, as the packages of this system name it.
mkdir -p "$stage/debian"
printf 'Source: %s\n\nPackage: %s\nArchitecture: amd64\nDescription: x\n' "$name" "$name" > "$stage/debian/control"
found=$(cd "$stage" && dpkg-shlibdeps -O "${programs[@]/#/-eroot/usr/bin/}" 2> "$stage/log") ||
    { cat "$stage/log" >&2; fail "dpkg-shlibdeps failed"; }
found=${found#shlibs:Depends=}
[[ -n $found && $found == *libc6* ]] || fail "dpkg-shlibdeps found nothing"

# Ubuntu 24.04 gave some libraries a name ending in t64. Both names are allowed, whichever system
# this runs on.
depends=""
while IFS= read -r one; do
    package=${one%% *}
    limit=${one#"$package"}
    case $package in
        *t64) one="$package$limit | ${package%t64}$limit" ;;
        libasound2 | libglib2.0-0 | libgtk-3-0) one="$package$limit | ${package}t64$limit" ;;
    esac
    depends+="$one, "
done < <(sed 's/, */\n/g' <<<"$found")

installed_size=$(du -k -s --exclude=DEBIAN "$root" | cut -f1)
# udisks2 opens, formats and ejects sticks; it needs mkfs.fat of dosfstools for that.
cat > "$root/DEBIAN/control" <<CONTROL
Package: $name
Version: $version
Architecture: amd64
Maintainer: mstumberger <mstumberger@users.noreply.github.com>
Installed-Size: $installed_size
Depends: ${depends}udisks2, dosfstools, debconf (>= 0.5) | debconf-2.0
Recommends: pkexec | policykit-1, xdg-utils
Section: sound
Priority: optional
Homepage: https://github.com/mstumberger/dj-organizer
Description: DJ music library, set builder and USB sticks for CDJs
 dj-organizer keeps one master folder without duplicate tracks, finds tempo, key
 and beat grid, builds sets that rise in tempo and energy and stay in key, and
 writes USB sticks for CDJ players.
CONTROL

(cd "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)

mkdir -p -- "$out_dir"
deb="$out_dir/${name}_${version}_amd64.deb"
dpkg-deb --build --root-owner-group "$root" "$deb"
echo "built: $deb"
