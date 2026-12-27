use std::os::fd::AsFd;

use zbus::zvariant::{Fd, OwnedObjectPath};

use super::*;
use crate::drive::{Identity, Refusal, Volume, judge};

#[test]
fn labels() {
    assert_eq!(label(" my stick ").unwrap(), "MY STICK");
    for bad in ["", "  ", "TWELVE CHARS", "a/b", "š", "a\nb", "-;rm"] {
        assert!(label(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn test_file_finds_any_changed_block() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t");
    write_test(&path).unwrap();
    compare_test(&path).unwrap();
    assert!(
        write_test(&path).is_err(),
        "an existing file must not be overwritten"
    );
    let good = fs::read(&path).unwrap();
    let mut bad = good.clone();
    bad[TEST_BLOCK * 7 + 5] ^= 1;
    fs::write(&path, &bad).unwrap();
    assert!(compare_test(&path).is_err());
    // A block that repeats an earlier one, as on a stick with a false capacity.
    let mut bad = good.clone();
    bad.copy_within(0..TEST_BLOCK, TEST_BLOCK * 9);
    fs::write(&path, &bad).unwrap();
    assert!(compare_test(&path).is_err());
    fs::write(&path, &good[..good.len() - 1]).unwrap();
    assert!(compare_test(&path).is_err());
}

#[test]
fn layout_is_checked() {
    let size = 64_000_000_000;
    let good = Drive {
        identity: Identity {
            device: "/dev/sdx".into(),
            device_number: 1,
            block_object: "/b".into(),
            drive_object: "/d".into(),
            serial: "1".into(),
            size,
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
        table: Some("dos".into()),
        volumes: vec![
            Volume::default(),
            Volume {
                kind: "vfat".into(),
                version: "FAT32".into(),
                label: "DJ".into(),
                partition_type: "0x0c".into(),
                size: size - ALIGN,
                ..Volume::default()
            },
        ],
    };
    assert_eq!(layout_problem(&good, "DJ"), None);
    let bad = |change: &dyn Fn(&mut Drive)| {
        let mut d = good.clone();
        change(&mut d);
        assert!(layout_problem(&d, "DJ").is_some());
    };
    bad(&|d| d.table = Some("gpt".into()));
    bad(&|d| d.table = None);
    bad(&|d| d.volumes[1].partition_type = "0x0b".into());
    bad(&|d| d.volumes[1].version = "FAT16".into());
    bad(&|d| d.volumes[1].kind = "exfat".into());
    bad(&|d| d.volumes[1].label.clear());
    bad(&|d| d.volumes[1].size /= 2);
    bad(&|d| d.volumes.push(Volume::default()));
    bad(&|d| d.volumes.truncate(1));
}

/// An attached image file. Detached also when the test fails.
struct Image<'a> {
    udisks: &'a Udisks,
    object: String,
}

impl<'a> Image<'a> {
    fn attach(udisks: &'a Udisks, path: &Path, offset: u64) -> Self {
        let file = File::options().read(true).write(true).open(path).unwrap();
        let mut options = crate::udisks::no_prompt();
        options.insert("offset", offset.into());
        let object: OwnedObjectPath = udisks
            .call(
                "/org/freedesktop/UDisks2/Manager",
                "org.freedesktop.UDisks2.Manager",
                "LoopSetup",
                &(Fd::from(file.as_fd()), options),
            )
            .unwrap();
        let image = Self {
            udisks,
            object: object.to_string(),
        };
        let device = image.drive().unwrap().identity.device;
        assert!(
            device.to_string_lossy().starts_with("/dev/loop"),
            "{device:?}"
        );
        image
    }

    fn drive(&self) -> anyhow::Result<Drive> {
        let all = self.udisks.whole_disks(true)?;
        all.into_iter()
            .find(|d| d.identity.block_object == self.object)
            .context("image is not attached")
    }

    fn detach(&self) -> anyhow::Result<()> {
        for volume in &self.drive()?.volumes {
            self.udisks.unmount(volume)?;
        }
        let options = (crate::udisks::no_prompt(),);
        self.udisks.call(
            &self.object,
            "org.freedesktop.UDisks2.Loop",
            "Delete",
            &options,
        )
    }
}

impl Drop for Image<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.detach() {
            eprintln!("{} stays attached: {e:#}", self.object);
        }
    }
}

/// Every call of the formatter through the real disk service, on image files.
///
/// The policy asks for a password to format a partition of a loop device (not of a stick), so
/// the partition's part of the image is attached on its own for that step.
/// 64 GB, because smaller sizes need a password too (see `needs_password`).
#[test]
#[ignore = "attaches image files through UDisks2; run with --ignored in a desktop session"]
fn makes_a_stick_on_an_image() {
    const SIZE: u64 = 64_000_000_000;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = dir.path().join("stick.img");
    // Sparse, so it takes only what is written.
    File::create_new(&path).unwrap().set_len(SIZE).unwrap();
    let udisks = Udisks::connect().unwrap();
    udisks.can_make_fat().unwrap();

    let whole = Image::attach(&udisks, &path, 0);
    let shown = whole.drive().unwrap();
    assert_eq!(shown.identity.size, SIZE);
    assert!(
        judge(&shown, &[], &[]).contains(&Refusal::NotUsb(String::new())),
        "the real check refuses images"
    );
    let approved = Approved::for_test(shown.identity.clone());
    let current = || -> anyhow::Result<Drive> {
        let now = udisks.whole_disks(true)?;
        drive::find_same(&approved, &now)
            .cloned()
            .map_err(|e| anyhow!(e))
    };
    udisks.make_table(&whole.object).unwrap();
    let partition = udisks.make_partition(&whole.object, ALIGN).unwrap();
    let made = settled(&current, |d| {
        (d.volumes.len() != 2).then(|| "no partition".into())
    })
    .unwrap();
    assert_eq!(made.table.as_deref(), Some("dos"));
    assert_eq!(made.volumes[1].object, partition);
    assert_eq!(made.volumes[1].partition_type, "0x0c");
    assert!(made.volumes[1].size >= SIZE - 2 * ALIGN);
    drop(whole);

    let inner = Image::attach(&udisks, &path, ALIGN);
    // Twice: the second time over files.
    for name in ["FIRST", "SECOND"] {
        udisks.unmount(&inner.drive().unwrap().volumes[0]).unwrap();
        make_fat(&udisks, &inner.object, name, SIZE).unwrap();
        let ready = |d: &Drive| (d.volumes[0].label != name).then(|| "no label".to_owned());
        let volume = settled(&|| inner.drive(), ready).unwrap().volumes[0].clone();
        assert_eq!((&*volume.kind, &*volume.version), ("vfat", "FAT32"));
        let report = prove(&udisks, &volume, &|| inner.drive()).unwrap();
        assert_eq!(report.cluster, 32_768);
        assert!(report.capacity > 63_900_000_000);
        assert_eq!(fs::read_dir(&report.mount).unwrap().count(), 0);
        assert_eq!(mounts::stick(&report.mount).unwrap(), report.mount);
        fs::write(report.mount.join("old.txt"), "x").unwrap();
    }
    drop(inner);

    // The whole image again, now complete, read back as the formatter does.
    let whole = Image::attach(&udisks, &path, 0);
    settled(&|| whole.drive(), |d| layout_problem(d, "SECOND")).unwrap();

    // Another drive in its place: refused before anything is written.
    let mut other = whole.drive().unwrap().identity;
    other.sequence += 1;
    let wrong = Approved::for_test(other);
    let current = || -> anyhow::Result<Drive> {
        let now = udisks.whole_disks(true)?;
        drive::find_same(&wrong, &now)
            .cloned()
            .map_err(|e| anyhow!(e))
    };
    assert!(erase(&udisks, &wrong, "THIRD", &current).is_err());
    assert_eq!(layout_problem(&whole.drive().unwrap(), "SECOND"), None);
}
