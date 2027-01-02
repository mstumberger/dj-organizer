use std::{
    fmt,
    path::{Path, PathBuf},
};

/// One whole drive as the system describes it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub identity: Identity,
    pub vendor: String,
    pub model: String,
    /// How it is connected, `usb` for USB.
    pub bus: String,
    /// The medium can be taken out: true for sticks, false for most USB hard disks.
    pub removable: bool,
    /// UDisks2 counts it as part of this computer.
    pub system: bool,
    pub read_only: bool,
    pub sector_size: u64,
    /// The drive can be switched off.
    pub can_power_off: bool,
    /// Drives with the same non-empty value are one physical device, as in a card reader.
    pub sibling: String,
    /// `dos`, `gpt` or none.
    pub table: Option<String>,
    /// The drive itself, then its partitions.
    pub volumes: Vec<Volume>,
}

/// What must be the same when a drive is shown and when it is erased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// For example `/dev/sdd`.
    pub device: PathBuf,
    pub device_number: u64,
    pub block_object: String,
    pub drive_object: String,
    pub serial: String,
    pub size: u64,
    /// The kernel counts every drive it sees: plugging one in again changes this.
    pub sequence: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Volume {
    pub device: PathBuf,
    /// UDisks2 object, empty when only the kernel knows this partition.
    pub object: String,
    pub size: u64,
    /// `filesystem`, `crypto`, `raid`, `other` or empty.
    pub usage: String,
    /// For example `vfat`, `crypto_LUKS`, `LVM2_member`.
    pub kind: String,
    pub version: String,
    pub label: String,
    /// `0x0c` for FAT32 LBA; empty for the drive itself.
    pub partition_type: String,
    pub mounts: Vec<PathBuf>,
    pub swap: bool,
    pub read_only: bool,
    /// Used by another block device (LUKS, LVM, RAID and the like).
    pub held: bool,
    /// Listed in `/etc/fstab` or `/etc/crypttab`.
    pub configured: bool,
    pub used: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotUsb(String),
    System,
    ReadOnly(PathBuf),
    NoMedium,
    TooSmall,
    TooLarge,
    SectorSize(u64),
    NoSerial,
    /// Another device cannot be told apart from this one.
    Ambiguous(PathBuf),
    Mounted(PathBuf),
    Protected(PathBuf),
    Swap(PathBuf),
    /// LUKS, LVM, RAID and similar.
    Container(PathBuf, String),
    Configured(PathBuf),
    Unknown(PathBuf),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Refusal::*;
        match self {
            NotUsb(bus) if bus.is_empty() => write!(f, "it is not a USB drive"),
            NotUsb(bus) => write!(f, "it is not a USB drive (connected by {bus})"),
            System => write!(f, "it is a system or internal drive"),
            ReadOnly(d) => write!(f, "{} is read-only", d.display()),
            NoMedium => write!(f, "there is no medium in it"),
            TooSmall => write!(f, "it is too small for FAT32 with 32 KB clusters (2.2 GB)"),
            TooLarge => write!(f, "it is over 2 TB, the limit of an MBR partition table"),
            SectorSize(n) => write!(f, "it has {n}-byte sectors, players expect 512"),
            NoSerial => write!(
                f,
                "it has no serial number, so it cannot be told apart safely"
            ),
            Ambiguous(d) => write!(f, "{} looks like the same drive, unplug one", d.display()),
            Mounted(m) => write!(f, "it is in use at {}", m.display()),
            Protected(p) => write!(f, "it holds {}", p.display()),
            Swap(d) => write!(f, "{} is swap space", d.display()),
            Container(d, kind) => write!(f, "{} is part of {kind}", d.display()),
            Configured(d) => write!(
                f,
                "{} is listed in /etc/fstab or /etc/crypttab",
                d.display()
            ),
            Unknown(d) => write!(f, "{} is not known to the disk service", d.display()),
        }
    }
}

/// An MBR table counts at most this many sectors.
const MAX_SECTORS: u64 = 1 << 32;
pub const SECTOR: u64 = 512;
pub const CLUSTER: u64 = 32 * 1024;
/// Where the partition starts.
pub const ALIGN: u64 = 1024 * 1024;
/// Below this cluster count a filesystem is FAT16 by definition.
const MIN_CLUSTERS: u64 = 65_525;
/// Room for the reserved sectors and both allocation tables of the smallest filesystem.
const MIN_SIZE: u64 = MIN_CLUSTERS * CLUSTER + 4 * ALIGN;

const REMOVABLE_ROOTS: [&str; 2] = ["/media", "/run/media"];

/// Every reason not to erase `drive`; empty means it may be offered. `all` is every drive on
/// the computer, `protected` paths that must survive (the master folder).
pub fn judge(drive: &Drive, all: &[Drive], protected: &[PathBuf]) -> Vec<Refusal> {
    let id = &drive.identity;
    let mut why = Vec::new();
    if drive.bus != "usb" {
        why.push(Refusal::NotUsb(drive.bus.clone()));
    }
    if drive.system {
        why.push(Refusal::System);
    }
    if drive.read_only {
        why.push(Refusal::ReadOnly(id.device.clone()));
    }
    if id.size == 0 {
        why.push(Refusal::NoMedium);
    } else if id.size < MIN_SIZE {
        why.push(Refusal::TooSmall);
    }
    if id.size > MAX_SECTORS * SECTOR {
        why.push(Refusal::TooLarge);
    }
    if drive.sector_size != SECTOR {
        why.push(Refusal::SectorSize(drive.sector_size));
    }
    if id.serial.trim().is_empty() {
        why.push(Refusal::NoSerial);
    }
    let twin = |other: &&Drive| {
        let o = &other.identity;
        o.block_object != id.block_object
            && (o.drive_object == id.drive_object
                || o.device == id.device
                || o.device_number == id.device_number
                || (!id.serial.trim().is_empty() && o.serial.trim() == id.serial.trim()))
    };
    why.extend(
        all.iter()
            .filter(twin)
            .map(|o| Refusal::Ambiguous(o.identity.device.clone())),
    );
    for volume in &drive.volumes {
        judge_volume(volume, protected, &mut why);
    }
    why
}

fn judge_volume(v: &Volume, protected: &[PathBuf], why: &mut Vec<Refusal>) {
    if v.object.is_empty() {
        why.push(Refusal::Unknown(v.device.clone()));
    }
    if v.read_only {
        why.push(Refusal::ReadOnly(v.device.clone()));
    }
    in_use(v, protected, why);
}

/// What on a volume stops erasing and ejecting alike.
pub(crate) fn in_use(v: &Volume, protected: &[PathBuf], why: &mut Vec<Refusal>) {
    if v.swap || v.kind == "swap" {
        why.push(Refusal::Swap(v.device.clone()));
    }
    if v.held || ["crypto", "raid"].contains(&v.usage.as_str()) || is_member(&v.kind) {
        let kind = if v.kind.is_empty() {
            "another device"
        } else {
            &v.kind
        };
        why.push(Refusal::Container(v.device.clone(), kind.to_owned()));
    }
    if v.configured {
        why.push(Refusal::Configured(v.device.clone()));
    }
    for mount in &v.mounts {
        // Below the root, not the root itself: `/run/media` must not be a drive.
        let removable = REMOVABLE_ROOTS
            .iter()
            .any(|root| mount.starts_with(root) && mount != Path::new(root));
        if !removable {
            why.push(Refusal::Mounted(mount.clone()));
        }
        let held = protected.iter().filter(|p| p.starts_with(mount));
        why.extend(held.map(|p| Refusal::Protected(p.clone())));
    }
}

fn is_member(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    kind.ends_with("_member") || kind.starts_with("crypto") || ["bcache", "drbd"].contains(&&*kind)
}

/// Why the user must agree a second time before this drive is erased.
pub fn precious(drive: &Drive) -> Option<String> {
    drive.volumes.iter().find_map(|v| {
        if v.mounts.iter().any(|m| m.join("PIONEER").exists()) {
            return Some(format!("{} holds a rekordbox export", v.device.display()));
        }
        (v.usage == "filesystem" && v.mounts.is_empty()).then(|| {
            format!(
                "{} is not mounted, so its content cannot be shown; open it first",
                v.device.display()
            )
        })
    })
}

/// Permission to erase one drive. Only [`approve`] makes one.
#[derive(Debug)]
pub struct Approved(Identity);

impl Approved {
    pub fn identity(&self) -> &Identity {
        &self.0
    }

    /// Loop devices are always refused by [`judge`], so the test on an image needs this.
    #[cfg(all(unix, test))]
    pub(crate) fn for_test(identity: Identity) -> Self {
        Self(identity)
    }
}

/// The name the user has to type.
pub fn short_name(drive: &Drive) -> String {
    let name = drive.identity.device.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// `typed` is what the user entered after seeing `drive`.
pub fn approve(
    drive: &Drive,
    all: &[Drive],
    protected: &[PathBuf],
    typed: &str,
) -> Result<Approved, String> {
    let why = judge(drive, all, protected);
    if !why.is_empty() {
        return Err(reasons(&why));
    }
    let name = short_name(drive);
    if name.is_empty() || typed.trim_end_matches(['\n', '\r']) != name {
        return Err("the typed name does not match, nothing was changed".into());
    }
    Ok(Approved(drive.identity.clone()))
}

/// Finds the approved drive again and checks that it is still the same and still allowed.
pub fn recheck<'a>(
    approved: &Approved,
    now: &'a [Drive],
    protected: &[PathBuf],
) -> Result<&'a Drive, String> {
    let drive = find_same(approved, now)?;
    let why = judge(drive, now, protected);
    if why.is_empty() {
        Ok(drive)
    } else {
        Err(reasons(&why))
    }
}

pub(crate) fn find_same<'a>(approved: &Approved, now: &'a [Drive]) -> Result<&'a Drive, String> {
    now.iter()
        .find(|d| d.identity == approved.0)
        .ok_or_else(|| "the drive changed since it was shown, nothing was erased".into())
}

pub fn reasons(why: &[Refusal]) -> String {
    let list: Vec<String> = why
        .iter()
        .map(|r| crate::printable(&r.to_string()))
        .collect();
    format!("this drive is refused: {}", list.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn volume(device: &str) -> Volume {
        Volume {
            device: device.into(),
            object: format!("/blocks{device}"),
            ..Volume::default()
        }
    }

    fn stick() -> Drive {
        let mut fat = volume("/dev/sdx1");
        fat.usage = "filesystem".into();
        fat.kind = "vfat".into();
        fat.mounts = vec!["/run/media/dj/STICK".into()];
        Drive {
            identity: Identity {
                device: "/dev/sdx".into(),
                device_number: 0x850,
                block_object: "/blocks/sdx".into(),
                drive_object: "/drives/stick".into(),
                serial: "A1".into(),
                size: 64 * GB,
                sequence: 7,
            },
            vendor: "V".into(),
            model: "M".into(),
            bus: "usb".into(),
            removable: true,
            system: false,
            read_only: false,
            sector_size: 512,
            can_power_off: true,
            sibling: String::new(),
            table: Some("gpt".into()),
            volumes: vec![volume("/dev/sdx"), fat],
        }
    }

    fn other() -> Drive {
        let mut d = stick();
        d.identity.device = "/dev/sdy".into();
        d.identity.device_number = 0x860;
        d.identity.block_object = "/blocks/sdy".into();
        d.identity.drive_object = "/drives/other".into();
        d.identity.serial = "B2".into();
        d
    }

    fn why(change: impl Fn(&mut Drive)) -> Vec<Refusal> {
        let mut d = stick();
        change(&mut d);
        judge(&d, &[d.clone(), other()], &[])
    }

    #[test]
    fn a_plain_stick_is_offered() {
        assert_eq!(why(|_| ()), []);
        assert_eq!(why(|d| d.volumes.clear()), []);
        assert_eq!(
            why(|d| d.volumes[1].mounts = vec!["/media/dj/X".into()]),
            []
        );
        assert_eq!(why(|d| d.volumes[1].mounts.clear()), []);
    }

    #[test]
    fn only_usb() {
        for bus in ["", "sata", "nvme", "ata", "sdio", "ieee1394", "USB", "usb "] {
            assert_eq!(why(|d| d.bus = bus.into()), [Refusal::NotUsb(bus.into())]);
        }
    }

    #[test]
    fn no_system_drive() {
        assert_eq!(why(|d| d.system = true), [Refusal::System]);
    }

    #[test]
    fn no_drive_in_use_by_the_system() {
        for mount in [
            "/",
            "/home",
            "/home/dj",
            "/boot/efi",
            "/mnt/wd2tb",
            "/media",
            "/run/media",
            "/run/mediax/a",
            "/mediafiles",
            "/run",
            "/srv/media/x",
            "media/dj",
        ] {
            let got = why(|d| d.volumes[1].mounts.push(mount.into()));
            assert_eq!(got, [Refusal::Mounted(mount.into())], "{mount}");
        }
        // Also when the drive has a filesystem without a partition table.
        let got = why(|d| d.volumes[0].mounts.push("/".into()));
        assert_eq!(got, [Refusal::Mounted("/".into())]);
    }

    #[test]
    fn no_swap() {
        let dev = PathBuf::from("/dev/sdx1");
        assert_eq!(
            why(|d| d.volumes[1].swap = true),
            [Refusal::Swap(dev.clone())]
        );
        // Not active, but still swap space.
        assert_eq!(
            why(|d| d.volumes[1].kind = "swap".into()),
            [Refusal::Swap(dev)]
        );
    }

    #[test]
    fn nothing_read_only() {
        assert_eq!(
            why(|d| d.read_only = true),
            [Refusal::ReadOnly("/dev/sdx".into())]
        );
        let got = why(|d| d.volumes[1].read_only = true);
        assert_eq!(got, [Refusal::ReadOnly("/dev/sdx1".into())]);
    }

    #[test]
    fn size_limits() {
        let size = |n: u64| why(|d| d.identity.size = n);
        assert_eq!(size(2 * 1024 * GB), []);
        assert_eq!(size(MAX_SECTORS * 512), []);
        assert_eq!(size(MAX_SECTORS * 512 + 512), [Refusal::TooLarge]);
        assert_eq!(size(4000 * GB), [Refusal::TooLarge]);
        assert_eq!(size(0), [Refusal::NoMedium]);
        assert_eq!(size(2 * GB), [Refusal::TooSmall]);
        assert_eq!(size(MIN_SIZE), []);
        assert_eq!(why(|d| d.sector_size = 4096), [Refusal::SectorSize(4096)]);
    }

    #[test]
    fn no_luks_lvm_or_raid() {
        for (usage, kind) in [
            ("crypto", "crypto_LUKS"),
            ("raid", "LVM2_member"),
            ("raid", "linux_raid_member"),
            ("", "zfs_member"),
            ("other", "bcache"),
            ("", "isw_raid_member"),
        ] {
            for part in 0..2 {
                let got = why(|d| {
                    d.volumes[part].usage = usage.into();
                    d.volumes[part].kind = kind.into();
                });
                let dev = stick().volumes[part].device.clone();
                assert_eq!(got, [Refusal::Container(dev, kind.into())]);
            }
        }
        let got = why(|d| d.volumes[1].held = true);
        assert_eq!(got, [Refusal::Container("/dev/sdx1".into(), "vfat".into())]);
    }

    #[test]
    fn no_configured_or_unknown_partition() {
        let dev = PathBuf::from("/dev/sdx1");
        assert_eq!(
            why(|d| d.volumes[1].configured = true),
            [Refusal::Configured(dev.clone())]
        );
        assert_eq!(
            why(|d| d.volumes[1].object.clear()),
            [Refusal::Unknown(dev)]
        );
    }

    #[test]
    fn nothing_ambiguous() {
        let with = |change: &dyn Fn(&mut Drive)| {
            let mut o = other();
            change(&mut o);
            judge(&stick(), &[stick(), o], &[])
        };
        let twin = [Refusal::Ambiguous("/dev/sdy".into())];
        assert_eq!(with(&|_| ()), []);
        assert_eq!(with(&|o| o.identity.serial = " A1 ".into()), twin);
        assert_eq!(
            with(&|o| o.identity.drive_object = "/drives/stick".into()),
            twin
        );
        assert_eq!(with(&|o| o.identity.device_number = 0x850), twin);
        let same_name = with(&|o| o.identity.device = "/dev/sdx".into());
        assert_eq!(same_name, [Refusal::Ambiguous("/dev/sdx".into())]);
        assert_eq!(
            why(|d| d.identity.serial = "  ".into()),
            [Refusal::NoSerial]
        );
    }

    #[test]
    fn not_the_drive_with_the_music_library() {
        let home = PathBuf::from("/run/media/dj/STICK/DJ");
        let d = stick();
        assert_eq!(
            judge(&d, &[], std::slice::from_ref(&home)),
            [Refusal::Protected(home)]
        );
        assert_eq!(judge(&d, &[], &["/run/media/dj/STICK2/DJ".into()]), []);
    }

    #[test]
    fn every_reason_is_reported() {
        let got = why(|d| {
            d.bus = "nvme".into();
            d.system = true;
            d.volumes[1].mounts = vec!["/".into()];
        });
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn approval_needs_the_exact_name() {
        let d = stick();
        let ok = |typed: &str| approve(&d, std::slice::from_ref(&d), &[], typed).is_ok();
        assert!(ok("sdx") && ok("sdx\n") && ok("sdx\r\n"));
        for typed in [
            "", "\n", "y", "yes", "sdX", "sdx1", "sd", "sdy", " sdx", "/dev/sdx",
        ] {
            assert!(!ok(typed), "{typed:?}");
        }
        let mut bad = stick();
        bad.system = true;
        assert!(approve(&bad, &[], &[], "sdx").is_err());
        let mut nameless = stick();
        nameless.identity.device = "/".into();
        assert!(approve(&nameless, &[], &[], "").is_err());
    }

    #[test]
    fn any_change_after_approval_stops_it() {
        let d = stick();
        let approved = approve(&d, std::slice::from_ref(&d), &[], "sdx").unwrap();
        let again = |change: &dyn Fn(&mut Drive)| {
            let mut now = stick();
            change(&mut now);
            recheck(&approved, &[now], &[]).is_ok()
        };
        assert!(again(&|_| ()));
        assert!(!again(&|d| d.identity.serial = "A2".into()));
        assert!(!again(&|d| d.identity.size += 512));
        assert!(!again(&|d| d.identity.device = "/dev/sdz".into()));
        assert!(!again(&|d| d.identity.device_number += 16));
        assert!(!again(&|d| d.identity.block_object = "/blocks/sdz".into()));
        assert!(!again(&|d| d.identity.drive_object = "/drives/z".into()));
        assert!(!again(&|d| d.identity.sequence += 1));
        // Same drive, but something started to use it.
        assert!(!again(&|d| d.volumes[1].held = true));
        assert!(!again(&|d| d.volumes[1].mounts = vec!["/home".into()]));
        assert!(recheck(&approved, &[], &[]).is_err());
        // A twin plugged in meanwhile.
        let mut twin = other();
        twin.identity.serial = "A1".into();
        assert!(recheck(&approved, &[stick(), twin], &[]).is_err());
    }
}

#[cfg(test)]
mod precious_tests {
    use super::*;

    fn stick(volume: Volume) -> Drive {
        Drive {
            identity: Identity {
                device: "/dev/sdx".into(),
                device_number: 1,
                block_object: String::new(),
                drive_object: String::new(),
                serial: "1".into(),
                size: 64 << 30,
                sequence: 1,
            },
            vendor: String::new(),
            model: String::new(),
            bus: "usb".into(),
            removable: true,
            system: false,
            read_only: false,
            sector_size: 512,
            can_power_off: true,
            sibling: String::new(),
            table: None,
            volumes: vec![volume],
        }
    }

    #[test]
    fn an_export_or_unseen_content_needs_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            stick(Volume {
                usage: "filesystem".into(),
                mounts: vec![dir.path().to_owned()],
                ..Volume::default()
            })
        };
        assert_eq!(precious(&open()), None);
        std::fs::create_dir(dir.path().join("PIONEER")).unwrap();
        assert!(precious(&open()).unwrap().contains("rekordbox"));

        let unseen = Volume {
            usage: "filesystem".into(),
            ..Volume::default()
        };
        assert!(precious(&stick(unseen)).unwrap().contains("not mounted"));
        assert_eq!(precious(&stick(Volume::default())), None);
    }
}
