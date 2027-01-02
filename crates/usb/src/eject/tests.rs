use std::cell::RefCell;

use zbus::Message;

use super::*;
use crate::drive::Refusal;

type Change = Box<dyn Fn(&mut Vec<Drive>)>;
type Case<'a> = (&'a dyn Fn(&mut Drive), Refusal);

/// A disk service that records what it was asked to do.
#[derive(Default)]
struct Fake {
    drives: RefCell<Vec<Drive>>,
    log: RefCell<Vec<String>>,
    /// Device that cannot be unmounted, and the D-Bus error name it gives.
    stuck: Option<(&'static str, &'static str)>,
    flush_fails: bool,
    power_fails: bool,
    /// A desktop opens the stick just before it is switched off.
    opened_late: bool,
    /// Happens before the listing that follows the unmounting.
    meanwhile: Option<Change>,
}

fn bus_error(name: &str) -> anyhow::Error {
    let message = Message::method_call("/x", "Unmount")
        .unwrap()
        .build(&())
        .unwrap();
    let name = name.to_owned().try_into().unwrap();
    anyhow::Error::new(zbus::Error::MethodError(
        name,
        Some("target is busy".into()),
        message,
    ))
    .context("disk service: Unmount")
    .context("cannot unmount")
}

impl Disk for Fake {
    fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        let unmounted = self.log.borrow().iter().any(|l| l.starts_with("unmount"));
        if let Some(change) = self.meanwhile.as_ref().filter(|_| unmounted) {
            change(&mut self.drives.borrow_mut());
        }
        Ok(self.drives.borrow().clone())
    }

    fn flush(&self, mount: &Path) -> anyhow::Result<()> {
        self.log
            .borrow_mut()
            .push(format!("flush {}", mount.display()));
        ensure!(!self.flush_fails, "not all data was written");
        Ok(())
    }

    fn unmount(&self, volume: &Volume) -> anyhow::Result<()> {
        let device = volume.device.to_str().unwrap();
        self.log.borrow_mut().push(format!("unmount {device}"));
        if let Some((_, name)) = self.stuck.filter(|s| s.0 == device) {
            return Err(bus_error(name));
        }
        for d in self.drives.borrow_mut().iter_mut() {
            for v in d.volumes.iter_mut().filter(|v| v.device == volume.device) {
                v.mounts.clear();
            }
        }
        Ok(())
    }

    fn power_off(&self, drive_object: &str) -> anyhow::Result<()> {
        self.log.borrow_mut().push(format!("off {drive_object}"));
        if self.opened_late {
            self.drives.borrow_mut()[0].volumes[1].mounts = vec!["/run/media/dj/LATE".into()];
        }
        ensure!(!self.power_fails, "the device said\x1b[2J no");
        Ok(())
    }
}

const GB: u64 = 1_000_000_000;

fn volume(device: &str, mount: Option<&str>) -> Volume {
    Volume {
        device: device.into(),
        object: format!("/blocks{device}"),
        mounts: mount.into_iter().map(Into::into).collect(),
        ..Volume::default()
    }
}

/// A stick with two open partitions.
fn stick() -> Drive {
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
        table: Some("dos".into()),
        volumes: vec![
            volume("/dev/sdx", None),
            volume("/dev/sdx1", Some("/run/media/dj/ONE")),
            volume("/dev/sdx2", Some("/run/media/dj/TWO")),
        ],
    }
}

fn other(sibling: &str) -> Drive {
    let mut d = stick();
    d.identity.device = "/dev/sdy".into();
    d.identity.block_object = "/blocks/sdy".into();
    d.identity.drive_object = "/drives/other".into();
    d.sibling = sibling.into();
    d.volumes = vec![volume("/dev/sdy", None)];
    d
}

fn fake(drives: Vec<Drive>) -> Fake {
    Fake {
        drives: RefCell::new(drives),
        ..Fake::default()
    }
}

fn go(disk: &Fake) -> anyhow::Result<Ejected> {
    run(disk, &stick().identity, &[])
}

#[track_caller]
fn not_ready(disk: &Fake) -> String {
    let error = format!("{:#}", go(disk).unwrap_err());
    assert!(error.starts_with(NOT_READY), "{error}");
    assert!(
        !disk.log.borrow().iter().any(|l| l.starts_with("off")),
        "{:?}",
        disk.log.borrow()
    );
    error
}

const FLUSHED: [&str; 2] = ["flush /run/media/dj/ONE", "flush /run/media/dj/TWO"];
const UNMOUNTED: [&str; 2] = ["unmount /dev/sdx1", "unmount /dev/sdx2"];

#[test]
fn flushes_everything_unmounts_everything_then_switches_off() {
    let disk = fake(vec![stick(), other("")]);
    assert_eq!(go(&disk).unwrap(), Ejected::Off);
    let want = [&FLUSHED[..], &UNMOUNTED, &["off /drives/stick"]].concat();
    assert_eq!(*disk.log.borrow(), want);
}

#[test]
fn a_busy_partition_stops_it() {
    let mut disk = fake(vec![stick()]);
    disk.stuck = Some(("/dev/sdx2", BUSY));
    let error = not_ready(&disk);
    assert!(
        error.ends_with(
            "a program still uses /run/media/dj/TWO. Close its windows and files, then eject \
             again. Do not unplug the stick yet."
        ),
        "{error}"
    );
    assert_eq!(*disk.log.borrow(), [&FLUSHED[..], &UNMOUNTED].concat());

    // Another failure is not called busy, whatever its text says.
    disk.stuck = Some(("/dev/sdx1", "org.freedesktop.UDisks2.Error.NotAuthorized"));
    disk.drives = RefCell::new(vec![stick()]);
    disk.log.borrow_mut().clear();
    let error = not_ready(&disk);
    assert!(
        !error.contains("a program still uses") && error.contains("NotAuthorized"),
        "{error}"
    );
}

#[test]
fn a_failed_flush_unmounts_nothing() {
    let mut disk = fake(vec![stick()]);
    disk.flush_fails = true;
    assert!(not_ready(&disk).contains("not all data was written"));
    assert_eq!(*disk.log.borrow(), FLUSHED[..1]);
}

#[test]
fn a_changed_identity_stops_it() {
    let mut new = stick();
    new.identity.sequence += 1;
    let disk = fake(vec![new]);
    assert!(not_ready(&disk).contains("changed since it was shown"));
    assert!(disk.log.borrow().is_empty());

    let mut disk = fake(vec![stick()]);
    disk.meanwhile = Some(Box::new(|d| d[0].identity.sequence = 8));
    assert!(not_ready(&disk).contains("changed since it was shown"));
}

#[test]
fn a_new_mount_stops_it() {
    let mut disk = fake(vec![stick()]);
    disk.meanwhile = Some(Box::new(|d| {
        d[0].volumes[1].mounts = vec!["/run/media/dj/AGAIN".into()];
    }));
    assert!(not_ready(&disk).contains("opened again at /run/media/dj/AGAIN"));
}

#[test]
fn a_refusal_that_appears_after_unmounting_stops_it() {
    let mut disk = fake(vec![stick()]);
    disk.meanwhile = Some(Box::new(|d| d[0].volumes[1].held = true));
    assert!(not_ready(&disk).contains("is part of"));
}

#[test]
fn stays_on_when_switching_off_is_not_possible_or_would_cut_a_sibling() {
    let closed = |drives: Vec<Drive>| {
        let disk = fake(drives);
        let done = go(&disk).unwrap();
        assert_eq!(*disk.log.borrow(), [&FLUSHED[..], &UNMOUNTED].concat());
        done
    };
    let mut fixed = stick();
    fixed.can_power_off = false;
    assert_eq!(closed(vec![fixed]), Ejected::Closed(None));
    let mut slot = stick();
    slot.sibling = "reader".into();
    assert_eq!(
        closed(vec![slot.clone(), other("reader")]),
        Ejected::Closed(None)
    );
    let mut lun = other("");
    lun.identity.drive_object = "/drives/stick".into();
    assert_eq!(closed(vec![stick(), lun]), Ejected::Closed(None));
    // Its own entry and unrelated readers do not count.
    let disk = fake(vec![slot, other("another reader")]);
    assert_eq!(go(&disk).unwrap(), Ejected::Off);
}

#[test]
fn a_failed_power_off_is_told() {
    let mut disk = fake(vec![stick()]);
    disk.power_fails = true;
    let done = go(&disk).unwrap();
    assert_eq!(done, Ejected::Closed(Some("the device said[2J no".into())));
    assert_eq!(
        done.to_string(),
        "Everything is written and the stick is closed, but it could not be switched off \
         (the device said[2J no). Wait until its light stops blinking, then unplug it."
    );
    assert_eq!(Ejected::Off.to_string(), "You can unplug it now.");
    assert_eq!(
        Ejected::Closed(None).to_string(),
        "Everything is written and the stick is closed. You can take it out."
    );
}

#[test]
fn a_stick_opened_just_before_switching_off_is_not_called_closed() {
    let mut disk = fake(vec![stick()]);
    disk.power_fails = true;
    disk.opened_late = true;
    let error = format!("{:#}", go(&disk).unwrap_err());
    assert!(error.starts_with(NOT_READY), "{error}");
    assert!(
        error.contains("opened again at /run/media/dj/LATE"),
        "{error}"
    );
}

#[test]
fn refused_drives_are_left_alone() {
    let dev = PathBuf::from("/dev/sdx1");
    let cases: [Case; 8] = [
        (&|d| d.bus = "sata".into(), Refusal::NotUsb("sata".into())),
        (&|d| d.system = true, Refusal::System),
        (&|d| d.identity.size = 0, Refusal::NoMedium),
        (&|d| d.volumes[1].swap = true, Refusal::Swap(dev.clone())),
        (
            &|d| d.volumes[1].held = true,
            Refusal::Container(dev.clone(), "another device".into()),
        ),
        (
            &|d| d.volumes[1].configured = true,
            Refusal::Configured(dev.clone()),
        ),
        (
            &|d| d.volumes[2].mounts.push("/home/dj/x".into()),
            Refusal::Mounted("/home/dj/x".into()),
        ),
        (
            &|d| d.volumes[1].object.clear(),
            Refusal::Unknown(dev.clone()),
        ),
    ];
    for (change, want) in cases {
        let mut d = stick();
        change(&mut d);
        assert_eq!(refusals(&d, &[]), std::slice::from_ref(&want));
        let disk = fake(vec![d]);
        let identity = disk.drives.borrow()[0].identity.clone();
        let error = format!("{:#}", run(&disk, &identity, &[]).unwrap_err());
        assert!(error.contains(NOT_READY), "{error}");
        assert!(disk.log.borrow().is_empty(), "{want:?}");
    }

    let home = PathBuf::from("/run/media/dj/TWO/DJ");
    let protected = std::slice::from_ref(&home);
    assert_eq!(
        refusals(&stick(), protected),
        [Refusal::Protected(home.clone())]
    );
    let disk = fake(vec![stick()]);
    assert!(run(&disk, &stick().identity, protected).is_err());
    assert!(disk.log.borrow().is_empty());
}

#[test]
fn what_stops_erasing_does_not_have_to_stop_ejecting() {
    let changes: [&dyn Fn(&mut Drive); 6] = [
        &|d| d.read_only = true,
        &|d| d.identity.size = 4000 * GB,
        &|d| d.volumes[1].kind = "exfat".into(),
        &|d| d.identity.serial.clear(),
        &|d| d.sector_size = 4096,
        // A partition only the kernel knows, with nothing open on it.
        &|d| {
            d.volumes[1].object.clear();
            d.volumes[1].mounts.clear();
        },
    ];
    for change in changes {
        let mut d = stick();
        change(&mut d);
        assert_eq!(refusals(&d, &[]), []);
    }
}
