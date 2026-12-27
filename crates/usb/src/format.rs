//! Erases an approved drive and proves that the result is what players need.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context, anyhow, bail, ensure};

use crate::{
    drive::{self, ALIGN, Approved, CLUSTER, Drive, SECTOR},
    mounts,
    udisks::Udisks,
};

const TEST_FILE: &str = "dj-organizer-test.bin";
const TEST_BLOCK: usize = 1024 * 1024;

#[derive(Debug)]
pub struct Report {
    pub mount: PathBuf,
    pub capacity: u64,
    pub cluster: u64,
}

/// mkfs.fat takes 32 KB clusters by itself above 32 GiB. Below that it must be told, and
/// UDisks2 asks for a password for that.
pub fn needs_password(size: u64) -> bool {
    size <= 33 * 1024 * 1024 * 1024
}

/// Up to 11 characters that every player shows.
pub fn label(text: &str) -> anyhow::Result<String> {
    let label = text.trim().to_ascii_uppercase();
    let allowed = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || " _-".contains(c);
    if label.is_empty() || label.len() > 11 || !label.chars().all(allowed) {
        bail!("a label has 1 to 11 letters, digits, spaces, '-' or '_'");
    }
    Ok(label)
}

/// Erases the approved drive. Leaves the new stick mounted.
pub fn format(
    udisks: &Udisks,
    approved: &Approved,
    protected: &[PathBuf],
    label: &str,
) -> anyhow::Result<Report> {
    let current = || -> anyhow::Result<Drive> {
        let now = udisks.drives()?;
        drive::recheck(approved, &now, protected)
            .cloned()
            .map_err(|e| anyhow!(e))
    };
    erase(udisks, approved, label, &current)
}

/// `current` finds the approved drive and refuses when anything about it changed. It is asked
/// again before every step that writes.
fn erase(
    udisks: &Udisks,
    approved: &Approved,
    name: &str,
    current: &dyn Fn() -> anyhow::Result<Drive>,
) -> anyhow::Result<Report> {
    let name = label(name)?;
    udisks.can_make_fat()?;
    for volume in &current()?.volumes {
        udisks.unmount(volume)?;
    }
    let still = current()?;
    if let Some(v) = still.volumes.iter().find(|v| !v.mounts.is_empty()) {
        bail!(
            "{} is still mounted, nothing was erased",
            v.device.display()
        );
    }
    let object = &approved.identity().block_object;
    udisks.make_table(object)?;

    let empty = current().context("the drive changed after its table was written")?;
    ensure!(
        empty.volumes.len() == 1,
        "the new partition table is not empty"
    );
    let partition = udisks.make_partition(object, ALIGN)?;
    settled(current, |d| {
        let ours = d.volumes.len() == 2 && d.volumes[1].object == partition;
        (!ours).then(|| "the new partition is not on this drive".to_owned())
    })?;
    make_fat(udisks, &partition, &name, approved.identity().size)
        .context("the old content is gone, but the stick is not formatted yet; run format again")?;
    let done = settled(current, |d| layout_problem(d, &name))?;
    prove(udisks, &done.volumes[1], current)
}

fn make_fat(udisks: &Udisks, partition: &str, name: &str, size: u64) -> anyhow::Result<()> {
    let sectors = (CLUSTER / SECTOR).to_string();
    let args: &[&str] = if needs_password(size) {
        &["-F", "32", "-s", &sectors]
    } else {
        &[]
    };
    udisks.make_fat(partition, name, args)
}

/// Checks clusters and capacity, then writes, syncs and compares a test file.
fn prove(
    udisks: &Udisks,
    partition: &drive::Volume,
    current: &dyn Fn() -> anyhow::Result<Drive>,
) -> anyhow::Result<Report> {
    let mount = mounted(udisks, partition, current)?;
    let space = mounts::space(&mount)?;
    ensure!(
        space.cluster == CLUSTER,
        "clusters are {} bytes, not 32 KB",
        space.cluster
    );
    ensure!(
        space.total >= partition.size / 100 * 99,
        "the filesystem is smaller than the drive"
    );

    let test = mount.join(TEST_FILE);
    write_test(&test)?;
    // Mounted again, so that the file is read from the stick and not from memory.
    udisks.call::<_, ()>(
        &partition.object,
        "org.freedesktop.UDisks2.Filesystem",
        "Unmount",
        &(crate::udisks::no_prompt(),),
    )?;
    let mount = mounted(udisks, partition, current)?;
    let test = mount.join(TEST_FILE);
    compare_test(&test)?;
    fs::remove_file(&test)?;
    Ok(Report {
        mount,
        capacity: space.total,
        cluster: space.cluster,
    })
}

/// Mounts the partition, or takes the mount a desktop made first.
fn mounted(
    udisks: &Udisks,
    partition: &drive::Volume,
    current: &dyn Fn() -> anyhow::Result<Drive>,
) -> anyhow::Result<PathBuf> {
    let error = match udisks.mount(&partition.object) {
        Ok(path) => return Ok(path),
        Err(e) => e,
    };
    let now = current()?;
    let same = now
        .volumes
        .into_iter()
        .find(|v| v.object == partition.object);
    same.and_then(|v| v.mounts.into_iter().next()).ok_or(error)
}

/// The disk service needs a moment until it describes a change.
fn settled(
    current: &dyn Fn() -> anyhow::Result<Drive>,
    problem: impl Fn(&Drive) -> Option<String>,
) -> anyhow::Result<Drive> {
    let mut last = String::new();
    for _ in 0..50 {
        let drive = current()?;
        match problem(&drive) {
            None => return Ok(drive),
            Some(p) => last = p,
        }
        thread::sleep(Duration::from_millis(200));
    }
    bail!("the stick is not as intended: {last}")
}

fn layout_problem(drive: &Drive, name: &str) -> Option<String> {
    let [_, p] = drive.volumes.as_slice() else {
        return Some(format!(
            "{} partitions",
            drive.volumes.len().saturating_sub(1)
        ));
    };
    let table = drive.table.as_deref().unwrap_or("none");
    let checks = [
        (table == "dos", format!("partition table {table}")),
        (
            p.partition_type == "0x0c",
            format!("partition type {}", p.partition_type),
        ),
        (
            p.kind == "vfat" && p.version == "FAT32",
            format!("filesystem {} {}", p.kind, p.version),
        ),
        (p.label == name, format!("label {:?}", p.label)),
        (
            p.size + 2 * ALIGN >= drive.identity.size,
            format!("partition of {} bytes", p.size),
        ),
    ];
    checks.into_iter().find(|(ok, _)| !ok).map(|(_, what)| what)
}

/// Different in every block, so a stick that repeats or drops blocks is noticed.
fn test_block(index: u64) -> Vec<u8> {
    let mut state = index.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut block = Vec::with_capacity(TEST_BLOCK);
    while block.len() < TEST_BLOCK {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        block.extend(state.to_le_bytes());
    }
    block
}

const TEST_BLOCKS: u64 = 32;

fn write_test(path: &Path) -> anyhow::Result<()> {
    let mut file = File::create_new(path)?;
    for i in 0..TEST_BLOCKS {
        file.write_all(&test_block(i))?;
    }
    file.sync_all()?;
    Ok(())
}

fn compare_test(path: &Path) -> anyhow::Result<()> {
    let mut file = File::open(path)?;
    let mut read = vec![0; TEST_BLOCK];
    for i in 0..TEST_BLOCKS {
        file.read_exact(&mut read)?;
        ensure!(
            read == test_block(i),
            "the test file came back changed: the stick is faulty"
        );
    }
    ensure!(file.read(&mut read)? == 0, "the test file came back longer");
    Ok(())
}

#[cfg(test)]
mod tests;
