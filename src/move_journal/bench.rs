//! Optional, synthetic, warm-cache comparison of publication and restoration.
//! Excludes fixture creation, repacking, output validation, folder scans, UI,
//! and the assertions checking the resulting identities and payloads.
use super::{ensure_clear, same_file, with_profile};
use crate::{archive, platform, state::StateStore};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const MIB: usize = 1 << 20;
const ROUNDS: usize = 5;

fn prepare(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

// Reproduce the old full read/write + flush + protected rename, not the
// complete historical application. Never use a clone or filesystem copy API.
fn copy_and_publish(source: &Path, stage: &Path, dest: &Path, replace: bool) -> Result<()> {
    let original = platform::fingerprint(source)?;
    let mut input = File::open(source)?;
    let mut output = File::create_new(stage)?;
    let mut buffer = vec![0; MIB];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
    }
    output.sync_all()?;
    drop(output);
    platform::set_modified_ns(stage, original.modified_ns)?;
    let guard = platform::guard_output(stage)?;
    platform::publish_guarded(&guard, dest, replace)
}

fn measure(moving: bool, original: &[u8], repacked: &[u8]) -> Result<(Duration, Duration)> {
    let temp = tempfile::tempdir()?;
    let root = platform::normalized_path(temp.path())?;
    let profile = root.join("profile");
    let folder = root.join("Synthetic");
    let backups = folder.join(archive::BACKUP_FOLDER_NAME);
    fs::create_dir(&profile)?;
    fs::create_dir_all(&backups)?;
    let store = StateStore::new(profile);
    let target = folder.join("Bench.Package.1.var");
    let backup = backups.join("Bench.Package.1.var.bak");
    let temporary = folder.join(".varrecomp-output-bench.tmp");
    let stop = AtomicBool::new(false);
    prepare(&target, original)?;
    prepare(&temporary, repacked)?;
    let before = platform::fingerprint(&target)?;
    let replacement = platform::fingerprint(&temporary)?;
    let publish_time = {
        let _source = platform::source_guard(&target)?;
        let output = platform::guard_output(&temporary)?;
        let started = Instant::now();
        if moving {
            // Actual pin_move, durable intent, two guarded renames and cleanup.
            with_profile(&store, || {
                archive::move_first_backup(
                    &target,
                    &backup,
                    &before,
                    &temporary,
                    &output,
                    &replacement,
                    &stop,
                )
            })?;
        } else {
            copy_and_publish(&target, &backups.join("backup.tmp"), &backup, false)?;
            platform::publish_guarded(&output, &target, true)?;
        }
        started.elapsed()
    };
    ensure_clear(&store)?;
    let saved = platform::fingerprint(&backup)?;
    ensure!(same_file(&before, &saved) == moving);
    ensure!(same_file(&replacement, &platform::fingerprint(&target)?));
    ensure!(fs::read(&target)? == repacked && fs::read(&backup)? == original);

    let rows = archive::list_backups(&folder)?;
    ensure!(rows.len() == 1 && rows[0].restorable());
    let started = Instant::now();
    if moving {
        ensure!(archive::restore(&rows[0], &stop)?.verified);
    } else {
        let _source = platform::read_guard(&backup, false)?;
        let _target = platform::source_guard(&target)?;
        copy_and_publish(&backup, &folder.join("restore.tmp"), &target, true)?;
    }
    let restore_time = started.elapsed();
    let restored = platform::fingerprint(&target)?;
    ensure!(before.modified_ns == restored.modified_ns && fs::read(&target)? == original);
    ensure!(backup.try_exists()? != moving);
    if moving {
        ensure!(same_file(&saved, &restored) && same_file(&before, &restored));
    } else {
        ensure!(same_file(&saved, &platform::fingerprint(&backup)?));
    }
    Ok((publish_time, restore_time))
}

fn median_ms(mut values: [Duration; ROUNDS]) -> f64 {
    values.sort_unstable();
    values[ROUNDS / 2].as_secs_f64() * 1000.0
}

#[test]
#[ignore = "opt-in synthetic 32 MiB comparison; writes over 900 MiB across five rounds"]
fn compare_copy_and_move() -> Result<()> {
    let mut original = vec![0u8; 32 * MIB];
    let mut state = 7u32;
    for chunk in original.as_chunks_mut::<4>().0 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    let repacked: Vec<_> = original.iter().map(|byte| !byte).collect();
    let mut copy = [(Duration::ZERO, Duration::ZERO); ROUNDS];
    let mut moved = copy;
    for round in 0..ROUNDS {
        // Alternate the order to reduce systematic cache/order bias.
        let move_first = round.is_multiple_of(2);
        for moving in [move_first, !move_first] {
            let samples = if moving { &mut moved } else { &mut copy };
            samples[round] = measure(moving, &original, &repacked)?;
        }
    }
    println!(
        "32 MiB synthetic payload, {ROUNDS} rounds, warm-cache medians (ms): \
         backup + publish: simulated copy {:.3}, guarded move {:.3}; \
         restore: simulated copy {:.3}, guarded move {:.3}. \
         Excludes setup, archive processing/verification, list reads, UI and post-checks.",
        median_ms(copy.map(|v| v.0)),
        median_ms(moved.map(|v| v.0)),
        median_ms(copy.map(|v| v.1)),
        median_ms(moved.map(|v| v.1))
    );
    Ok(())
}
