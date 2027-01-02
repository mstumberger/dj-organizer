#!/usr/bin/env bash
# The scripts of the package, on a made-up system in a temporary folder and without root.
# Usage: packaging/deb/test-scripts.sh
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
[[ $(id -u) -ne 0 ]] || { echo "not as root: it would change this system" >&2; exit 1; }

export DJO_TEST_ROOT
DJO_TEST_ROOT=$(mktemp -d)
trap 'rm -rf -- "$DJO_TEST_ROOT"' EXIT
root=$DJO_TEST_ROOT
export SUDO_USER=tester
unset PKEXEC_UID

menu=$root/usr/share/applications/dj-organizer.desktop
desk=$root/home/tester/Desktop
shortcut=$desk/dj-organizer.desktop
record=$root/var/lib/dj-organizer/shortcut

apply() { bash -c '. "$1/postinst"; djo_apply "$2" "$3"' x "$here" "$1" "$2"; }
remove() { bash -c '. "$1/postrm"; djo_remove_all' x "$here"; }
purge() { bash -c '. "$1/postrm"; djo_remove_all; djo_purge_state' x "$here"; }
fresh() {
    rm -rf -- "${root:?}"/*
    mkdir -p "$desk" "$root/usr/share/dj-organizer"
    cp "$here/dj-organizer.desktop" "$root/usr/share/dj-organizer/"
}
count=0
check() {
    count=$((count + 1))
    local text=$1
    shift
    "$@" || { echo "FAILED: $text" >&2; exit 1; }
}

fresh
apply true true
check "menu item" cmp -s "$menu" "$here/dj-organizer.desktop"
check "shortcut" cmp -s "$shortcut" "$here/dj-organizer.desktop"
check "shortcut can be started" test -x "$shortcut"
apply true true
check "a second time (update) changes nothing" test -f "$shortcut" -a -f "$menu"
apply false false
check "no menu item when not wanted" test ! -e "$menu"
check "no shortcut when not wanted" test ! -e "$shortcut" -a ! -e "$record"

fresh
apply true true
echo mine > "$desk/other.desktop"
remove
check "remove takes both away" test ! -e "$menu" -a ! -e "$shortcut"
check "remove leaves other files" test -f "$desk/other.desktop"
apply true true
purge
check "purge takes the record too" test ! -e "$root/var/lib/dj-organizer"

# Nothing is written through a link or over something that is not a file.
fresh
echo theirs > "$root/victim"
ln -s "$root/victim" "$shortcut"
apply true true
check "a link is not followed" grep -qx theirs "$root/victim"
check "a link is not recorded" test ! -e "$record"
fresh
mkdir "$shortcut"
apply true true
check "a folder stays" test -d "$shortcut" -a ! -e "$record"

# A desktop outside the home folder is not used.
fresh
rmdir "$desk"
mkdir "$root/outside"
ln -s "$root/outside" "$desk"
apply true true
check "nothing outside the home folder" test -z "$(ls -A "$root/outside")"

# A record that somebody changed deletes nothing else.
fresh
apply true true
echo theirs > "$root/victim"
printf '%s\n%s\n' "$root/victim" tester > "$record"
remove
check "only our file is deleted" test -f "$root/victim"
printf '%s\n%s\n' "$root/victim" tester > "$root/list"
mkdir -p "$root/var/lib/dj-organizer"
ln -sf "$root/list" "$record"
remove
check "a record that is a link is not read" test -f "$root/victim"

# Odd names of users.
for user in root '../x' 'a b' '-x' ''; do
    fresh
    SUDO_USER=$user apply true true 2>/dev/null
    check "no shortcut for user '$user'" test ! -e "$shortcut"
    check "but the menu item" test -f "$menu"
done

echo "ok: $count checks"
