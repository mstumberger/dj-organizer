# dj-organizer

One master folder without duplicate tracks, playlists as lists, sets that rise in BPM and energy and stay in key, and USB sticks for CDJs.

## Install

Download the file for your system from the [newest release](https://github.com/mstumberger/dj-organizer/releases/latest).

- **Ubuntu 22.04 or newer (x86-64):** open `dj-organizer_<version>_amd64.deb`, or `sudo apt install ./dj-organizer_<version>_amd64.deb` in its folder.
  In a terminal it asks whether you want a menu item and a shortcut on the desktop. `sudo apt remove dj-organizer` takes it off again; your music and library stay.
- **Windows 10 or 11 (x86-64):** run `dj-organizer_<version>_x64-setup.exe`. It installs for you only and needs no administrator.

## Update

At the start, at most once a day, dj-organizer asks GitHub for the newest version; it sends nothing about you or your music. The version at the bottom left opens the
window where you turn that off, check by hand and update. An update never starts while music plays or a job runs. It saves everything, restarts the program and brings
back the open set. On Linux the system asks for your password, on Windows nothing is asked.

Only a version signed with the key of this project and higher than yours is installed. A program that did not come from the package or the installer, for example one
you built, only shows that there is a new version.

## Build

```bash
cargo build --release -p dj-organizer -p dj-organizer-desktop
(cd bridge && cargo build --release) && cp bridge/target/release/dj-organizer-cdj target/release/
```

`dj-organizer-desktop` is the window, `dj-organizer` the command line. `dj-organizer-cdj` writes the sticks and must be next to them.

## Windows

It works on Windows 10 and 11 (x64). Build with the MSVC toolchain of Rust; the bridge also needs Strawberry Perl and NASM, for the OpenSSL inside it:

```powershell
cargo build --release -p dj-organizer -p dj-organizer-desktop
cd bridge; cargo build --release; cd ..
mkdir programs; copy target\release\dj-organizer.exe, target\release\dj-organizer-desktop.exe, bridge\target\release\dj-organizer-cdj.exe programs
packaging\windows\build-installer.ps1 programs dist
```

The last line needs Node and makes `dj-organizer_<version>_x64-setup.exe`. It installs for one user, without administrator rights. Removing the program leaves the music, the library
and the settings where they are.

What is different there:

- The master folder is `DJ` in your user folder until you choose another. Settings are in `%APPDATA%\dj-organizer`.
- A stick is what Windows calls a removable drive. It must have FAT32 for an export; USB hard disks are not offered.
- Formatting and ejecting are not there yet. Format in Windows Explorer with FAT32 and an allocation unit of 32 kilobytes, and use "Safely Remove Hardware" before you unplug the stick.
- While `dj-organizer` runs in a console, an update installs nothing: the window comes back with the old version and says so. Update again when the command has ended.
- A file that another program has open is not moved; it is reported and stays where it is.
- A file name that is not valid Unicode is reported and left out.
- Tracks from another drive are copied, compared and only then removed. What NTFS keeps beside a file (alternate data streams) is not copied.

Next: formatting needs an administrator process that partitions the whole drive (MBR, FAT32 also above 32 GB) after the same checks as on Linux, with the drive's
serial number and bus from Windows; ejecting needs the volume to be locked, dismounted and switched off. Both take system calls that need `unsafe` code or a helper program.

## Order of work

The master folder is `--home`, or `DJ_ORGANIZER_HOME`, or `/mnt/wd2tb/DJ`, on Windows `DJ` in your user folder. It must exist.

| Step | Command | Changes music files |
|---|---|---|
| Record the music | `dj-organizer scan <folder>` | no |
| See the copies | `dj-organizer dups --fingerprint --html report.html` | no |
| Turn folders into playlists | `dj-organizer playlists import <folder>` | no |
| Show the plan | `dj-organizer organize` | no |
| Tidy up | `dj-organizer organize --apply` | moves, with `dj-organizer undo <run>` |
| BPM, key, grid, waveform | `dj-organizer analyze [--bpm 145-165]`, then `dj-organizer review` | no |
| Tag the music | `dj-organizer tags suggest`, then `dj-organizer tags accept <tag>` | no |
| Build a set | `dj-organizer build-set --minutes 60 --name Friday` | no |
| Copy to a stick | `dj-organizer export Friday --to <mount>` | writes to the stick |
| Copy as plain files | `dj-organizer files Friday --to <folder> [--rekordbox]` | no |
| Unplug a stick safely | `dj-organizer eject /dev/sdx` | no |

In the window the order is: Add folder, which scans it at once (Scan again repeats it); tracks appear while it runs; then the analysis dialog opens,
where you choose the tracks and the expected BPM. Every track shows its results as soon as it is done. "Tracks at once" says how much of the computer an analysis takes, also while it runs. A right click on a track, the menu key,
Shift+F10 or its `...` button analyses it (or all selected tracks) again, or gives them tags.
The same menu adds them to an existing or new playlist, or picks them for the set builder. In Playlists, Remove takes a track out of that list only. An analysis asked for while one runs waits for it, and a scan can run beside it.
Tags and sets are saved beside both. Moving files, playlists and sticks wait until both have ended.

The expected BPM decides where half and double readings go. A range narrower than an octave is searched as the octave around its middle, and a tempo
outside it is kept and marked to check.

An exact copy of an analysed track takes over its result, with what you corrected; a track you analyse yourself is always read again. Copies are found by
length and a piece of the audio, whatever their tags say. "Hide duplicates" shows one row for all files of a track: the same audio, or the same artist,
title and length. It changes no file; only Duplicates compares files in full. A playlist and a set take a track once, also when another file of it is chosen.
Importing a folder or a playlist file keeps what it holds.

Energy goes from 1 to 10 within a style: choose one under Style to rank its tracks among each other. Without a choice, each track is ranked in its own style.

Export... on a playlist or a set copies its tracks, byte for byte, into a new folder, numbered in playlist order (`--no-numbers` leaves the numbers
off). Nothing that exists is overwritten. For rekordbox (`--rekordbox`) the folder also gets an `.m3u8`, without any BPM, grid, key or cue of
dj-organizer: turn on Auto Analysis, then File > Import > Import Playlist. The list holds bare file names; when rekordbox does not find the files, give
the folder as its computer sees it (`--there E:\Friday`) for full paths. Ogg, Opus and WMA files are left out, because rekordbox cannot read them.
This has not been tried on a real rekordbox yet.

Before the first `organize --apply`, back up the music and the rekordbox library: moving files breaks the paths in rekordbox.
Only `purge` deletes music. Only `format` erases a drive, after you type its name.

The mixer is at the bottom of the window: A and B at a track load it on one of two decks, and Preview mix plays how the tracks of a set or playlist go into
each other. Playing never changes a file. A track takes 10 MB of memory a minute; of a very long one only the first 20 minutes or so are loaded.

Automix hands the decks over to the set or playlist and back: switched off, what plays goes on and the decks are yours. Curve sets how long the crossfader
leaves both decks at full volume.

A deck whose track has no beat grid offers Analyse right there, and the Grid row can analyse it again.

Under each waveform are eight cue pads: press one to go there, an empty one to set a cue, right-click for its name, colour, a loop or Delete. The analysis finds
the parts of a track (intro, beat, breaks, outro) and sets Mix in, Drop, Break and Mix out by itself; it never touches a cue of yours, and says so when it is not
sure. The preview comes in at Mix in and leaves inside a part with the beat, so long intros and outros are skipped. Right-click a cue and choose Use as Mix in
or Use as Mix out to have it exactly there.

An export puts the cues on the stick, on the same pads with name and the nearest of the players' eight colours, and as memory cues. A, B and C are Mix in, Drop and
Mix out, because older players show no more. Loops stay in the app. A cue that was set on a player stays there, and the export says so; which cues are
dj-organizer's own is kept on the stick in `.dj-organizer/cues.json`. A cue of the library that was deleted on the player comes back with the next export.

Turn the wheel over a knob or fader, or drag it; Shift makes fine steps and a double-click puts it back. The zoomed waveform goes from the whole track to
single samples. Loops, a beat grid that you correct while it plays (saved in the library as set by hand), and the length and shape of the transitions of a preview are
there too. Right-click a control and choose MIDI Learn to move it with a controller; what it learns is in `~/.config/dj-organizer/midi.json`. The page's own tests:
`node --test apps/desktop/ui-tests/*.test.mjs`.

The Set builder takes only tracks with the tags you choose, never those with a tag you leave out, and can stay within playlists or avoid ones already played. Tags are
suggested from genres and folder names and count only after you accept them. Draw the BPM and energy you want over the set, say how long you plan to play
each track (60 minutes at 3:00 is 20 tracks; Preview mix follows it), keep the tracks you like and change the others. A saved set is an ordinary playlist that can be opened and changed again.
Swap and Add open a search over all tracks: type words in any order, Enter takes one, Shift+Enter plays it on a free deck. Tracks that fit come first, the others say
why not. Drag tracks by their number, or a search result onto a track or between two. Remove, or Delete on the selected tracks, takes them out of this set only: no file is deleted, and they stay out when you change the others, until you add them again. Tracks picked in the Library (Use in set builder), in a playlist (Build a set around these) or under Built around are in every set built; the program chooses their places.
Open starts from any playlist, and Import playlist file from an .m3u or .m3u8;
both stay as they are until you save over them. Without a start and end BPM a steady rise goes evenly through the tempos of your tracks.
F11 or the button on the left switches full screen; Escape leaves it once no search, drag or selection is open.
On the command line: `dj-organizer build-set --minutes 60 --each 3:00 --tag Schranz --not-tag Hip-Hop --bpm-curve 0=150,60=160,100=152`.

Keys come from dj-organizer's own analysis of the audio, unless you set one yourself. A key marked with `?` is one the analysis is not sure of: check it by ear. Keys in file tags are never used, only mentioned under `dj-organizer review`.

## Publishing (maintainer)

Once, before the first release:

1. Make a key outside the repository: `openssl genpkey -algorithm ed25519 -out key.pem`
2. Write its public half over `NO KEY`: `openssl pkey -in key.pem -pubout -out crates/update/public-key.txt`, and commit that file.
3. Store the private half as a repository secret: `gh secret set RELEASE_SIGNING_KEY < key.pem`
4. Keep a copy of `key.pem` in a safe place and nowhere else. Installed programs accept only this key: if it is lost, users download once by hand; if it leaks, make a
   new pair and tell them to do the same.

For every release:

1. Raise the version in `Cargo.toml` (`[workspace.package]`) and in `bridge/Cargo.toml`, both also in their `Cargo.lock`. Only plain versions like `1.2.3` are offered as updates.
2. **Actions - Release - Run workflow** with that version, for example `v1.2.3`. It tests, builds the package and the installer, signs `SHA256SUMS.txt`, checks the
   signature with the key in the program and publishes one release. Without the secret or the public key it stops.

Check a release by hand: `openssl pkeyutl -verify -rawin -pubin -inkey crates/update/public-key.txt -sigfile SHA256SUMS.txt.sig -in SHA256SUMS.txt`, then
`sha256sum --ignore-missing -c SHA256SUMS.txt`. A package from programs you have built: `packaging/deb/build-deb.sh <folder with the three programs>`.

## Licence

`bridge/` is AGPL-3.0-or-later, because it links dj-usb-tkit. It runs as a separate program.
