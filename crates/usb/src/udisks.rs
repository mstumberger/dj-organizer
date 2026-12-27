//! Reads drives from UDisks2, checked against what the kernel says in /proc and /sys.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use zbus::{
    blocking::Connection,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value},
};

use crate::{
    drive::{Drive, Identity, Volume},
    mounts::{self, Mount},
};

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";

type Properties = HashMap<String, OwnedValue>;
type Object = HashMap<String, Properties>;
type Objects = HashMap<OwnedObjectPath, Object>;
pub(crate) type Options<'a> = HashMap<&'a str, Value<'a>>;

pub struct Udisks {
    bus: Connection,
}

/// No password window: a drive that needs one is not ours to erase.
pub(crate) fn no_prompt<'a>() -> Options<'a> {
    HashMap::from([("auth.no_user_interaction", Value::from(true))])
}

fn text(p: &Properties, key: &str) -> anyhow::Result<String> {
    let value = p
        .get(key)
        .with_context(|| format!("disk service gave no {key}"))?;
    match &**value {
        Value::Str(s) => Ok(s.to_string()),
        Value::ObjectPath(o) => Ok(o.to_string()),
        _ => bail!("disk service: {key} is not text"),
    }
}

fn number(p: &Properties, key: &str) -> anyhow::Result<u64> {
    let value = p
        .get(key)
        .with_context(|| format!("disk service gave no {key}"))?;
    u64::try_from(value).with_context(|| key.to_owned())
}

fn flag(p: &Properties, key: &str) -> anyhow::Result<bool> {
    let value = p
        .get(key)
        .with_context(|| format!("disk service gave no {key}"))?;
    bool::try_from(value).with_context(|| key.to_owned())
}

/// Paths come as bytes ending in zero.
fn path_of(bytes: Vec<u8>) -> PathBuf {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    OsString::from_vec(bytes[..end].to_vec()).into()
}

fn device(p: &Properties) -> anyhow::Result<PathBuf> {
    let value = p.get("Device").context("disk service gave no Device")?;
    Ok(path_of(value.try_clone()?.try_into()?))
}

fn mount_points(p: &Properties) -> anyhow::Result<Vec<PathBuf>> {
    let value = p
        .get("MountPoints")
        .context("disk service gave no MountPoints")?;
    let list: Vec<Vec<u8>> = value.try_clone()?.try_into()?;
    Ok(list.into_iter().map(path_of).collect())
}

/// The system state that UDisks2 is compared with.
struct Kernel {
    mounts: Vec<Mount>,
    swaps: Vec<PathBuf>,
}

fn sys(device: &Path) -> anyhow::Result<PathBuf> {
    let name = device.file_name().context("device without a name")?;
    Ok(Path::new("/sys/class/block").join(name))
}

fn sys_number(path: PathBuf) -> anyhow::Result<u64> {
    let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    Ok(text.trim().parse()?)
}

/// Partitions the kernel has on `device`.
fn partitions(device: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(sys(device)?)? {
        let entry = entry?;
        if entry.path().join("partition").exists() {
            found.push(Path::new("/dev").join(entry.file_name()));
        }
    }
    found.sort();
    Ok(found)
}

fn volume(path: &Path, object: Option<(&str, &Object)>, kernel: &Kernel) -> anyhow::Result<Volume> {
    let mut v = Volume {
        device: path.to_owned(),
        ..Volume::default()
    };
    v.held = fs::read_dir(sys(path)?.join("holders"))?.next().is_some();
    let mut number_here = None;
    if let Some((name, object)) = object {
        let block = &object[BLOCK];
        v.object = name.to_owned();
        v.size = number(block, "Size")?;
        v.usage = text(block, "IdUsage")?;
        v.kind = text(block, "IdType")?;
        v.version = text(block, "IdVersion")?;
        v.label = text(block, "IdLabel")?;
        v.read_only = flag(block, "ReadOnly")?;
        v.held |= text(block, "MDRaidMember")? != "/";
        let configuration = block.get("Configuration").context("no Configuration")?;
        v.configured = !matches!(&**configuration, Value::Array(a) if a.is_empty());
        number_here = Some(number(block, "DeviceNumber")?);
        if let Some(partition) = object.get(PARTITION) {
            v.partition_type = text(partition, "Type")?;
        }
        if let Some(filesystem) = object.get(FILESYSTEM) {
            v.mounts = mount_points(filesystem)?;
        }
    }
    for mount in &kernel.mounts {
        let ours = Some(mount.device_number) == number_here || mount.source == path;
        if ours && !v.mounts.contains(&mount.path) {
            v.mounts.push(mount.path.clone());
        }
    }
    v.swap = kernel
        .swaps
        .iter()
        .any(|s| s == path || v.mounts.iter().any(|m| below(s, m)));
    v.used = v
        .mounts
        .first()
        .and_then(|m| mounts::space(m).ok())
        .map(|s| s.total - s.free);
    Ok(v)
}

fn below(file: &Path, mount: &Path) -> bool {
    mount != Path::new("/") && file.starts_with(mount)
}

impl Udisks {
    pub fn connect() -> anyhow::Result<Self> {
        let bus = Connection::system().context("cannot reach the system bus")?;
        Ok(Self { bus })
    }

    pub(crate) fn call<B, R>(
        &self,
        object: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> anyhow::Result<R>
    where
        B: serde::Serialize + DynamicType,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let reply = self
            .bus
            .call_method(Some(SERVICE), object, Some(interface), method, body)
            .with_context(|| format!("disk service: {method}"))?;
        Ok(reply.body().deserialize()?)
    }

    fn objects(&self) -> anyhow::Result<Objects> {
        self.call(
            ROOT,
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            &(),
        )
    }

    /// Every whole drive, internal ones too: the decision needs to see them all.
    pub fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        self.whole_disks(false)
    }

    /// `loops`: attached images instead of drives.
    pub(crate) fn whole_disks(&self, loops: bool) -> anyhow::Result<Vec<Drive>> {
        let objects = self.objects()?;
        let kernel = Kernel {
            mounts: mounts::read()?,
            swaps: mounts::swaps()?,
        };
        let mut found = Vec::new();
        for (path, object) in &objects {
            let Some(block) = object.get(BLOCK) else {
                continue;
            };
            let drive_object = text(block, "Drive")?;
            let drive = objects.iter().find(|(p, _)| p.as_str() == drive_object);
            let drive = drive.and_then(|(_, o)| o.get(DRIVE));
            let wanted = if loops {
                object.contains_key(LOOP)
            } else {
                drive.is_some()
            };
            if !wanted || object.contains_key(PARTITION) {
                continue;
            }
            // A drive that vanishes while it is read is not there any more.
            let device = device(block)?;
            if sys(&device)?.exists() {
                found.push(describe(
                    path,
                    object,
                    drive_object,
                    drive,
                    &objects,
                    &kernel,
                )?);
            }
        }
        found.sort_by(|a, b| a.identity.device.cmp(&b.identity.device));
        Ok(found)
    }

    pub(crate) fn unmount(&self, volume: &Volume) -> anyhow::Result<()> {
        for _ in &volume.mounts {
            // Without force: a busy stick stays as it is.
            self.call::<_, ()>(&volume.object, FILESYSTEM, "Unmount", &(no_prompt(),))
                .with_context(|| format!("cannot unmount {}", volume.device.display()))?;
        }
        Ok(())
    }

    /// Switches the USB device of `drive_object` off, as if it was unplugged.
    pub(crate) fn power_off(&self, drive_object: &str) -> anyhow::Result<()> {
        self.call(drive_object, DRIVE, "PowerOff", &(no_prompt(),))
    }

    pub(crate) fn mount(&self, object: &str) -> anyhow::Result<PathBuf> {
        let path: String = self.call(object, FILESYSTEM, "Mount", &(no_prompt(),))?;
        Ok(path.into())
    }

    pub(crate) fn can_make_fat(&self) -> anyhow::Result<()> {
        let (ok, missing): (bool, String) = self.call(
            &format!("{ROOT}/Manager"),
            "org.freedesktop.UDisks2.Manager",
            "CanFormat",
            &("vfat",),
        )?;
        if !ok {
            bail!("cannot make FAT32: {missing} is missing");
        }
        Ok(())
    }

    /// Erases: a new, empty MBR table.
    pub(crate) fn make_table(&self, object: &str) -> anyhow::Result<()> {
        self.call(object, BLOCK, "Format", &("dos", no_prompt()))
    }

    /// One FAT32 LBA partition from `start` to the end of the drive. Gives its object.
    pub(crate) fn make_partition(&self, object: &str, start: u64) -> anyhow::Result<String> {
        let body = (start, 0u64, "0x0c", "", no_prompt());
        let made: OwnedObjectPath = self.call(object, TABLE, "CreatePartition", &body)?;
        Ok(made.to_string())
    }

    /// Erases: FAT32 on a partition. `args` for mkfs.fat make the system ask for a password.
    pub(crate) fn make_fat(&self, object: &str, label: &str, args: &[&str]) -> anyhow::Result<()> {
        let mut options = if args.is_empty() {
            no_prompt()
        } else {
            Options::new()
        };
        options.insert("label", Value::from(label));
        if !args.is_empty() {
            options.insert("mkfs-args", Value::from(args.to_vec()));
        }
        self.call(object, BLOCK, "Format", &("vfat", options))
    }
}

fn describe(
    path: &OwnedObjectPath,
    object: &Object,
    drive_object: String,
    drive: Option<&Properties>,
    objects: &Objects,
    kernel: &Kernel,
) -> anyhow::Result<Drive> {
    let block = &object[BLOCK];
    let whole = device(block)?;
    let from_drive = |key: &str| drive.map_or(Ok(String::new()), |d| text(d, key));
    let mut volumes = vec![volume(&whole, Some((path.as_str(), object)), kernel)?];
    for partition in partitions(&whole)? {
        let known = objects.iter().find(|(_, o)| {
            o.contains_key(PARTITION)
                && o.get(BLOCK).and_then(|b| device(b).ok()).as_ref() == Some(&partition)
        });
        volumes.push(volume(
            &partition,
            known.map(|(p, o)| (p.as_str(), o)),
            kernel,
        )?);
    }
    let sys = sys(&whole)?;
    Ok(Drive {
        identity: Identity {
            device_number: number(block, "DeviceNumber")?,
            block_object: path.to_string(),
            drive_object,
            serial: from_drive("Serial")?,
            size: number(block, "Size")?,
            sequence: sys_number(sys.join("diskseq"))?,
            device: whole,
        },
        vendor: from_drive("Vendor")?,
        model: from_drive("Model")?,
        bus: from_drive("ConnectionBus")?,
        removable: drive.map_or(Ok(false), |d| flag(d, "MediaRemovable"))?,
        system: flag(block, "HintSystem")?,
        read_only: flag(block, "ReadOnly")?,
        sector_size: sys_number(sys.join("queue/logical_block_size"))?,
        can_power_off: drive.map_or(Ok(false), |d| flag(d, "CanPowerOff"))?,
        sibling: from_drive("SiblingId")?,
        table: object.get(TABLE).map(|t| text(t, "Type")).transpose()?,
        volumes,
    })
}
