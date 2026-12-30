//! Streaming VAR operations. No payload is extracted to a filesystem path.
//!
//! zip supplies the library decompressors/ZIP index. A narrowly scoped STORED
//! writer retains raw central metadata that generic ZIP writer APIs discard.
//! Repacking checks member sizes and CRCs before commit. Backups and restores
//! move the original file itself, without decoding it or copying its contents.
use crate::{
    model::{BackupRecord, Fingerprint, Inspection, RepackResult, RestoreResult, check_cancel},
    platform, progress, safety,
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use tempfile::{Builder, TempPath};
use zip::ZipArchive;

const CHUNK: usize = 1024 * 1024;
const ZIP64_THRESHOLD: u64 = 0xffff_ffff;
const METADATA_LIMIT: usize = 256 * 1024 * 1024;
const ENTRY_LIMIT: u64 = 500_000;
pub const BACKUP_FOLDER_NAME: &str = "VARrecomp Backups";

/// A new backup is a rename, so only the verified output needs to be allocated.
pub fn required_space(output_size: u64) -> u64 {
    output_size
}

// Fault injection is compiled only into unit tests, never the shipped engine.
#[cfg(test)]
type TestHook = Box<dyn FnMut(&str, &Path) -> Result<()>>;
#[cfg(test)]
thread_local! { static TEST_HOOK: std::cell::RefCell<Option<TestHook>> = const { std::cell::RefCell::new(None) }; }

#[cfg(test)]
pub(crate) fn with_test_hook<R>(
    hook: impl FnMut(&str, &Path) -> Result<()> + 'static,
    action: impl FnOnce() -> R,
) -> R {
    struct RestoreHook(Option<TestHook>);
    impl Drop for RestoreHook {
        fn drop(&mut self) {
            TEST_HOOK.with(|current| *current.borrow_mut() = self.0.take());
        }
    }
    let _restore = RestoreHook(TEST_HOOK.with(|current| current.replace(Some(Box::new(hook)))));
    action()
}

fn checkpoint(_stage: &str, _path: &Path) -> Result<()> {
    #[cfg(test)]
    TEST_HOOK.with(|hook| {
        if let Some(callback) = hook.borrow_mut().as_mut() {
            callback(_stage, _path)
        } else {
            Ok(())
        }
    })?;
    Ok(())
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}
fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}
fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}
fn push16(data: &mut Vec<u8>, n: u16) {
    data.extend_from_slice(&n.to_le_bytes());
}
fn push32(data: &mut Vec<u8>, n: u32) {
    data.extend_from_slice(&n.to_le_bytes());
}
fn push64(data: &mut Vec<u8>, n: u64) {
    data.extend_from_slice(&n.to_le_bytes());
}

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    utf8: bool,
    extra: Vec<u8>,
    local_extra: Vec<u8>,
    comment: Vec<u8>,
    made_by: u16,
    needed: u16,
    time: u16,
    date: u16,
    internal_attr: u16,
    external_attr: u32,
    size: u64,
    crc: u32,
    method: u16,
}

#[derive(Debug)]
struct Directory {
    start: u64,
    size: u64,
    count: usize,
}

fn preflight_directory(path: &Path, stop: &AtomicBool) -> Result<Directory> {
    check_cancel(stop)?;
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    ensure!(length >= 22, "ZIP end record is missing");
    let tail_len = length.min(65535 + 22) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;
    // Require the selected footer/comment to reach EOF. Ambiguous trailing
    // data is rejected rather than trusting a different reader's candidate.
    let at = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            &tail[i..i + 4] == b"PK\x05\x06" && i + 22 + u16_at(&tail, i + 20) as usize == tail_len
        })
        .context("ZIP end record/comment is malformed or trailing data is present")?;
    let footer = &tail[at..];
    let end_position = length - tail_len as u64 + at as u64;
    ensure!(
        u16_at(footer, 4) == 0 && u16_at(footer, 6) == 0,
        "Multi-disk ZIP archives are not supported"
    );
    let mut count = u16_at(footer, 10) as u64;
    let mut size = u32_at(footer, 12) as u64;
    let mut relative = u32_at(footer, 16) as u64;
    let mut directory_end = end_position;
    let mut locator = [0u8; 20];
    let has_locator = if end_position >= 20 {
        file.seek(SeekFrom::Start(end_position - 20))?;
        file.read_exact(&mut locator)?;
        &locator[..4] == b"PK\x06\x07"
    } else {
        false
    };
    let needs_zip64 =
        count == u16::MAX as u64 || size == u32::MAX as u64 || relative == u32::MAX as u64;
    if has_locator {
        ensure!(
            u32_at(&locator, 4) == 0 && u32_at(&locator, 16) == 1,
            "Multi-disk ZIP64 archives are not supported"
        );
        let locator_position = end_position - 20;
        let declared_position = u64_at(&locator, 8);
        let minimum_position = locator_position
            .checked_sub(56)
            .context("Truncated ZIP64 end record")?;
        let mut found = None;
        // The second candidate handles an archive with a prepended stub and a
        // conventional 44-byte ZIP64 record whose offsets predate that stub.
        for position in [declared_position, minimum_position] {
            if position > minimum_position {
                continue;
            }
            file.seek(SeekFrom::Start(position))?;
            let mut record = [0u8; 56];
            file.read_exact(&mut record)?;
            let record_size = u64_at(&record, 4);
            if &record[..4] == b"PK\x06\x06"
                && record_size >= 44
                && record_size <= METADATA_LIMIT as u64
                && position
                    .checked_add(12)
                    .and_then(|n| n.checked_add(record_size))
                    == Some(locator_position)
            {
                found = Some((position, record));
                break;
            }
        }
        let (position, record) = found.context("Malformed or unsupported ZIP64 end record")?;
        ensure!(
            u32_at(&record, 16) == 0
                && u32_at(&record, 20) == 0
                && u64_at(&record, 24) == u64_at(&record, 32),
            "Invalid multi-disk ZIP64 record"
        );
        count = u64_at(&record, 32);
        size = u64_at(&record, 40);
        relative = u64_at(&record, 48);
        directory_end = position;
        if u16_at(footer, 10) != u16::MAX {
            ensure!(
                u16_at(footer, 10) as u64 == count,
                "ZIP and ZIP64 counts differ"
            );
        }
        if u32_at(footer, 12) != u32::MAX {
            ensure!(
                u32_at(footer, 12) as u64 == size,
                "ZIP and ZIP64 directory sizes differ"
            );
        }
    } else {
        ensure!(!needs_zip64, "ZIP64 locator is missing");
        ensure!(
            u16_at(footer, 8) == u16_at(footer, 10),
            "ZIP entry counts differ"
        );
    }
    ensure!(
        size <= METADATA_LIMIT as u64 && count <= ENTRY_LIMIT,
        "ZIP metadata exceeds supported size/entry limits"
    );
    ensure!(
        count.checked_mul(46).is_some_and(|minimum| minimum <= size),
        "ZIP count exceeds declared central directory size"
    );
    let start = directory_end
        .checked_sub(size)
        .context("ZIP central directory size exceeds file bounds")?;
    ensure!(
        start >= relative,
        "ZIP central directory offset exceeds physical bounds"
    );
    // Read only fixed 46-byte headers here: bounds/count are checked before
    // ZipArchive allocates its index or variable-size names/comments/extras.
    let mut cursor = start;
    for _ in 0..count {
        check_cancel(stop)?;
        ensure!(
            cursor
                .checked_add(46)
                .is_some_and(|end| end <= directory_end),
            "Truncated central directory"
        );
        file.seek(SeekFrom::Start(cursor))?;
        let mut header = [0u8; 46];
        file.read_exact(&mut header)?;
        ensure!(
            &header[..4] == b"PK\x01\x02",
            "ZIP central directory record missing"
        );
        let record_size = 46u64
            + u16_at(&header, 28) as u64
            + u16_at(&header, 30) as u64
            + u16_at(&header, 32) as u64;
        cursor = cursor
            .checked_add(record_size)
            .context("ZIP central directory overflow")?;
        ensure!(
            cursor <= directory_end,
            "ZIP central directory record exceeds bounds"
        );
    }
    ensure!(
        cursor == directory_end,
        "ZIP entry count omits central directory records"
    );
    Ok(Directory {
        start,
        size,
        count: count as usize,
    })
}

fn open_archive(path: &Path, stop: &AtomicBool) -> Result<ZipArchive<File>> {
    let directory = preflight_directory(path, stop)?;
    let archive = ZipArchive::new(File::open(path)?).context("Invalid VAR/ZIP archive")?;
    ensure!(
        !archive.has_duplicate_names(),
        "Duplicate ZIP filenames are not supported by this version; archive was not changed"
    );
    ensure!(
        archive.len() == directory.count && archive.central_directory_start() == directory.start,
        "ZIP reader disagrees with bounded central directory validation"
    );
    ensure!(
        directory.size <= METADATA_LIMIT as u64,
        "ZIP metadata exceeds supported limit"
    );
    Ok(archive)
}

fn parse_name_extra(
    raw: &[u8],
    flags: u16,
    extra: &[u8],
    fallback: &str,
) -> Result<(String, Vec<u8>, bool)> {
    ensure!(
        !raw.is_empty() && !raw.contains(&0),
        "Empty or NUL-containing ZIP filename"
    );
    let original_utf8 = if flags & 0x800 != 0 {
        Some(std::str::from_utf8(raw).context("Invalid UTF-8 ZIP filename")?)
    } else {
        None
    };
    let mut unicode = None;
    let mut retained = Vec::new();
    let mut at = 0;
    while at < extra.len() {
        ensure!(extra.len() - at >= 4, "Truncated ZIP extra-field header");
        let id = u16_at(extra, at);
        let len = u16_at(extra, at + 2) as usize;
        let end = at + 4 + len;
        ensure!(end <= extra.len(), "Truncated ZIP extra field 0x{id:04x}");
        if id == 0x7075 {
            ensure!(unicode.is_none(), "Duplicate Unicode path extra fields");
            let data = &extra[at + 4..end];
            ensure!(
                data.len() >= 5 && data[0] == 1,
                "Unsupported or truncated Unicode path extra field"
            );
            ensure!(
                u32_at(data, 1) == crc32fast::hash(raw),
                "Unicode path extra field does not match the header filename"
            );
            let name = std::str::from_utf8(&data[5..])
                .context("Invalid Unicode path filename encoding")?;
            ensure!(!name.is_empty(), "Empty Unicode path filename");
            ensure!(
                original_utf8.is_none_or(|original| original == name),
                "Unicode path extra field conflicts with UTF-8 filename"
            );
            ensure!(
                name.ends_with('/') == raw.ends_with(b"/"),
                "Unicode path extra field changes directory type"
            );
            unicode = Some(name.to_owned());
        } else if id != 0x0001 {
            retained.extend_from_slice(&extra[at..end]);
        }
        at = end;
    }
    let has_unicode = unicode.is_some();
    let name = unicode.unwrap_or_else(|| original_utf8.unwrap_or(fallback).to_owned());
    ensure!(
        !name.is_empty() && !name.contains(['\0', '\\']),
        "ZIP filename would be altered by rewriting"
    );
    ensure!(
        name.len() <= u16::MAX as usize,
        "UTF-8 filename exceeds ZIP limits"
    );
    Ok((name, retained, has_unicode))
}

fn read_entries(
    path: &Path,
    archive: &mut ZipArchive<File>,
    stop: &AtomicBool,
) -> Result<Vec<Entry>> {
    // zip's public index deduplicates raw names. Reject rather than silently
    // dropping earlier members or pretending to validate their payloads.
    ensure!(
        !archive.has_duplicate_names(),
        "Duplicate ZIP filenames are not supported by this version; archive was not changed"
    );
    // Each central record is at least 46 bytes. This bound also prevents
    // unbounded allocation for crafted empty-member collections.
    ensure!(
        archive.len() <= METADATA_LIMIT / 46,
        "ZIP metadata exceeds supported size limit"
    );
    let mut input = File::open(path)?;
    let mut entries = Vec::with_capacity(archive.len());
    let mut names = HashSet::new();
    let mut metadata_size = 0usize;
    let mut next_central = archive.central_directory_start();
    for index in 0..archive.len() {
        check_cancel(stop)?;
        let member = archive.by_index_raw(index)?;
        ensure!(
            member.central_header_start() == next_central,
            "ZIP central directory entries were skipped or reordered by the reader"
        );
        input.seek(SeekFrom::Start(member.central_header_start()))?;
        let mut h = [0u8; 46];
        input.read_exact(&mut h)?;
        ensure!(&h[..4] == b"PK\x01\x02", "Invalid central directory record");
        let nl = u16_at(&h, 28) as usize;
        let el = u16_at(&h, 30) as usize;
        let cl = u16_at(&h, 32) as usize;
        metadata_size = metadata_size
            .checked_add(46 + nl + el + cl)
            .context("ZIP metadata overflow")?;
        ensure!(
            metadata_size <= METADATA_LIMIT,
            "ZIP metadata exceeds supported size limit"
        );
        let mut data = vec![0u8; nl + el + cl];
        input.read_exact(&mut data)?;
        next_central = input.stream_position()?;
        let raw_name = &data[..nl];
        let flags = u16_at(&h, 8);
        ensure!(
            flags & (1 | 0x20 | 0x40 | 0x2000) == 0,
            "Encrypted or patched ZIP entries are not supported"
        );
        let method = u16_at(&h, 10);
        ensure!(
            matches!(method, 0 | 8 | 12 | 14),
            "Unsupported ZIP compression method: {method}"
        );
        ensure!(
            u16_at(&h, 34) == 0,
            "Multi-disk ZIP entries are not supported"
        );
        let fallback = member.name()?.into_owned();
        let (central_name, extra, central_unicode) =
            parse_name_extra(raw_name, flags, &data[nl..nl + el], &fallback)?;
        ensure!(
            !central_name.ends_with('/') || (member.size() == 0 && member.crc32() == 0),
            "Directory entry must be empty with a zero CRC"
        );
        // Do not trust a reader that silently reconciles inconsistent names.
        input.seek(SeekFrom::Start(member.header_start()))?;
        let mut local = [0u8; 30];
        input.read_exact(&mut local)?;
        ensure!(&local[..4] == b"PK\x03\x04", "Invalid local ZIP header");
        ensure!(
            u16_at(&local, 8) == method && u16_at(&local, 6) == flags,
            "Local and central ZIP flags/method differ"
        );
        let mut local_name = vec![0; u16_at(&local, 26) as usize];
        input.read_exact(&mut local_name)?;
        ensure!(
            local_name == raw_name,
            "Local and central ZIP filenames differ"
        );
        let local_extra_len = u16_at(&local, 28) as usize;
        metadata_size = metadata_size
            .checked_add(local_extra_len)
            .context("ZIP metadata overflow")?;
        ensure!(
            metadata_size <= METADATA_LIMIT,
            "ZIP metadata exceeds supported size limit"
        );
        let mut raw_local_extra = vec![0; local_extra_len];
        input.read_exact(&mut raw_local_extra)?;
        let (name, local_extra, local_unicode) =
            parse_name_extra(raw_name, flags, &raw_local_extra, &central_name)?;
        ensure!(
            !central_unicode || !local_unicode || name == central_name,
            "Local and central Unicode ZIP filenames differ"
        );
        ensure!(
            names.insert(name.clone()),
            "Duplicate normalized ZIP filename"
        );
        if flags & 8 == 0 {
            ensure!(
                u32_at(&local, 14) == member.crc32(),
                "Local and central ZIP CRC differ"
            );
        }
        entries.push(Entry {
            name,
            utf8: flags & 0x800 != 0,
            extra,
            local_extra,
            comment: data[nl + el..].to_vec(),
            made_by: u16_at(&h, 4),
            needed: u16_at(&h, 6),
            time: u16_at(&h, 12),
            date: u16_at(&h, 14),
            internal_attr: u16_at(&h, 36),
            external_attr: u32_at(&h, 38),
            size: member.size(),
            crc: member.crc32(),
            method,
        });
        progress::advance(1);
    }
    input.seek(SeekFrom::Start(next_central))?;
    let mut signature = [0u8; 4];
    input.read_exact(&mut signature)?;
    ensure!(
        &signature != b"PK\x01\x02",
        "ZIP entry count omits central directory records"
    );
    Ok(entries)
}

fn checked_member_copy(
    reader: &mut impl Read,
    mut output: Option<&mut HashedWriter>,
    entry: &Entry,
    buffer: &mut [u8],
    stop: &AtomicBool,
) -> Result<()> {
    let mut size = 0u64;
    let mut crc = crc32fast::Hasher::new();
    loop {
        check_cancel(stop)?;
        let n = reader
            .read(buffer)
            .with_context(|| format!("Reading ZIP member {}", entry.name))?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .context("ZIP member size overflow")?;
        ensure!(
            size <= entry.size,
            "ZIP member exceeds advertised size: {}",
            entry.name
        );
        crc.update(&buffer[..n]);
        if let Some(writer) = output.as_mut() {
            writer.write_all(&buffer[..n])?;
        }
        progress::advance(n as u64);
    }
    ensure!(
        size == entry.size && crc.finalize() == entry.crc,
        "ZIP size or CRC mismatch: {}",
        entry.name
    );
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct Sizes {
    payload: u64,
    stored: bool,
    output: u64,
}

struct Package {
    archive: ZipArchive<File>,
    entries: Vec<Entry>,
    sizes: Sizes,
}

fn needs_zip64(count: u64, directory_size: u64, directory_offset: u64) -> bool {
    count >= u16::MAX as u64
        || directory_size >= ZIP64_THRESHOLD
        || directory_offset >= ZIP64_THRESHOLD
}

/// Mirror the STORED writer's local/central records, regenerated Zip64 fields
/// and archive comment. No per-member compression ratio estimates are needed.
fn output_size(entries: &[Entry], comment_size: usize) -> Result<u64> {
    let mut offset = 0u64;
    let mut directory = 0u64;
    for entry in entries {
        let large = entry.size >= ZIP64_THRESHOLD;
        let large_offset = offset >= ZIP64_THRESHOLD;
        let local_extra = entry.local_extra.len() + if large { 20 } else { 0 };
        let central_extra = entry.extra.len()
            + if large || large_offset { 4 } else { 0 }
            + if large { 16 } else { 0 }
            + if large_offset { 8 } else { 0 };
        ensure!(
            local_extra <= u16::MAX as usize && central_extra <= u16::MAX as usize,
            "Rewritten ZIP extra fields exceed supported limit"
        );
        offset = offset
            .checked_add((30 + entry.name.len() + local_extra) as u64)
            .and_then(|n| n.checked_add(entry.size))
            .context("Output size overflow")?;
        directory += (46 + entry.name.len() + central_extra + entry.comment.len()) as u64;
        ensure!(
            directory <= METADATA_LIMIT as u64,
            "Rewritten ZIP metadata exceeds supported limit"
        );
    }
    let zip64_size = if needs_zip64(entries.len() as u64, directory, offset) {
        76
    } else {
        0
    };
    offset
        .checked_add(directory + zip64_size + 22 + comment_size as u64)
        .context("Output size overflow")
}

fn read_package(path: &Path, full: bool, stop: &AtomicBool) -> Result<Package> {
    check_cancel(stop)?;
    let mut archive = open_archive(path, stop)?;
    // Reading the freshly written directory is part of verification, not
    // another scan of the original. Preserve the completed write in the ETA.
    progress::begin(
        if full { "verify_index" } else { "inspect" },
        archive.len() as u64,
    );
    let entries = read_entries(path, &mut archive, stop)?;
    let payload = entries.iter().try_fold(0u64, |size, entry| {
        size.checked_add(entry.size)
            .context("Unpacked size exceeds u64")
    })?;
    let stored = entries.iter().all(|e| e.method == 0);
    let output = if stored {
        fs::metadata(path)?.len()
    } else {
        output_size(&entries, archive.comment().len())?
    };
    if full {
        progress::begin("verify", payload);
    }
    // One reusable allocation for the archive, none for a normal metadata scan.
    let mut buffer = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        check_cancel(stop)?;
        if full || entry.name.ends_with('/') {
            buffer.resize(CHUNK, 0);
            checked_member_copy(
                &mut archive.by_index(index)?,
                None,
                entry,
                &mut buffer,
                stop,
            )?;
        }
    }
    Ok(Package {
        archive,
        entries,
        sizes: Sizes {
            payload,
            stored,
            output,
        },
    })
}

fn inspect_inner(path: &Path, full: bool, stop: &AtomicBool) -> Result<Sizes> {
    Ok(read_package(path, full, stop)?.sizes)
}

pub fn inspect(path: &Path, stop: &AtomicBool) -> Result<Inspection> {
    plain_file(path)?;
    let before = platform::fingerprint(path)?;
    let sizes = inspect_inner(path, false, stop)?;
    let fingerprint = platform::fingerprint(path)?;
    ensure!(fingerprint == before, "Source changed during inspection");
    Ok(Inspection {
        unpacked_size: sizes.payload,
        fully_stored: sizes.stored,
        output_size: sizes.output,
        fingerprint,
    })
}

/// Calculate the expected digest while writing, not from a potentially
/// replaced temporary path. Read it back under the guard before committing.
struct HashedWriter {
    file: File,
    hash: Sha256,
    position: u64,
}
impl HashedWriter {
    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        self.file.write_all(data)?;
        self.hash.update(data);
        self.position += data.len() as u64;
        Ok(())
    }
}

fn write_stored(package: Package, output: &Path, stop: &AtomicBool) -> Result<String> {
    let Package {
        mut archive,
        entries,
        sizes,
    } = package;
    let archive_comment = archive.comment().to_vec();
    let mut writer = HashedWriter {
        file: OpenOptions::new().write(true).truncate(true).open(output)?,
        hash: Sha256::new(),
        position: 0,
    };
    let mut central = Vec::new();
    let mut buffer = vec![0; CHUNK];
    progress::begin("repack", sizes.payload);
    for (index, entry) in entries.iter().enumerate() {
        check_cancel(stop)?;
        let offset = writer.position;
        let large = entry.size >= ZIP64_THRESHOLD;
        let offset_large = offset >= ZIP64_THRESHOLD;
        let version = entry
            .needed
            .max(if large || offset_large { 45 } else { 20 });
        // The language encoding bit applies to the comment as well as the name.
        let flags = if entry.utf8 || !entry.name.is_ascii() {
            0x800
        } else {
            0
        };
        let mut local_extra = entry.local_extra.clone();
        if large {
            push16(&mut local_extra, 1);
            push16(&mut local_extra, 16);
            push64(&mut local_extra, entry.size);
            push64(&mut local_extra, entry.size);
        }
        ensure!(
            local_extra.len() <= u16::MAX as usize,
            "ZIP local extra fields exceed supported limit"
        );
        let size32 = if large { u32::MAX } else { entry.size as u32 };
        let mut header = Vec::with_capacity(30);
        header.extend_from_slice(b"PK\x03\x04");
        push16(&mut header, version);
        push16(&mut header, flags);
        push16(&mut header, 0);
        push16(&mut header, entry.time);
        push16(&mut header, entry.date);
        push32(&mut header, entry.crc);
        push32(&mut header, size32);
        push32(&mut header, size32);
        push16(&mut header, entry.name.len() as u16);
        push16(&mut header, local_extra.len() as u16);
        writer.write_all(&header)?;
        writer.write_all(entry.name.as_bytes())?;
        writer.write_all(&local_extra)?;
        checked_member_copy(
            &mut archive.by_index(index)?,
            Some(&mut writer),
            entry,
            &mut buffer,
            stop,
        )?;

        let mut extra = entry.extra.clone();
        if large || offset_large {
            push16(&mut extra, 1);
            push16(
                &mut extra,
                (if large { 16 } else { 0 }) + if offset_large { 8 } else { 0 },
            );
            if large {
                push64(&mut extra, entry.size);
                push64(&mut extra, entry.size);
            }
            if offset_large {
                push64(&mut extra, offset);
            }
        }
        ensure!(
            extra.len() <= u16::MAX as usize,
            "ZIP central extra fields exceed supported limit"
        );
        central.extend_from_slice(b"PK\x01\x02");
        push16(&mut central, entry.made_by);
        push16(&mut central, version);
        push16(&mut central, flags);
        push16(&mut central, 0);
        push16(&mut central, entry.time);
        push16(&mut central, entry.date);
        push32(&mut central, entry.crc);
        push32(&mut central, size32);
        push32(&mut central, size32);
        push16(&mut central, entry.name.len() as u16);
        push16(&mut central, extra.len() as u16);
        push16(&mut central, entry.comment.len() as u16);
        push16(&mut central, 0);
        push16(&mut central, entry.internal_attr);
        push32(&mut central, entry.external_attr);
        push32(
            &mut central,
            if offset_large {
                u32::MAX
            } else {
                offset as u32
            },
        );
        central.extend_from_slice(entry.name.as_bytes());
        central.extend_from_slice(&extra);
        central.extend_from_slice(&entry.comment);
        ensure!(
            central.len() <= METADATA_LIMIT,
            "Rewritten ZIP metadata exceeds supported limit"
        );
    }
    let directory_offset = writer.position;
    let directory_size = central.len() as u64;
    writer.write_all(&central)?;
    let count = entries.len() as u64;
    if needs_zip64(count, directory_size, directory_offset) {
        let zip64_offset = writer.position;
        let mut end64 = Vec::new();
        end64.extend_from_slice(b"PK\x06\x06");
        push64(&mut end64, 44);
        push16(&mut end64, 45);
        push16(&mut end64, 45);
        push32(&mut end64, 0);
        push32(&mut end64, 0);
        push64(&mut end64, count);
        push64(&mut end64, count);
        push64(&mut end64, directory_size);
        push64(&mut end64, directory_offset);
        end64.extend_from_slice(b"PK\x06\x07");
        push32(&mut end64, 0);
        push64(&mut end64, zip64_offset);
        push32(&mut end64, 1);
        writer.write_all(&end64)?;
    }
    let mut end = Vec::new();
    end.extend_from_slice(b"PK\x05\x06");
    push16(&mut end, 0);
    push16(&mut end, 0);
    let count16 = count.min(u16::MAX as u64) as u16;
    push16(&mut end, count16);
    push16(&mut end, count16);
    push32(&mut end, directory_size.min(u32::MAX as u64) as u32);
    push32(&mut end, directory_offset.min(u32::MAX as u64) as u32);
    push16(&mut end, archive_comment.len() as u16);
    end.extend_from_slice(&archive_comment);
    writer.write_all(&end)?;
    writer.file.flush()?;
    writer.file.sync_all()?;
    ensure!(
        writer.position == sizes.output,
        "ZIP output size differs from plan"
    );
    Ok(format!("{:x}", writer.hash.finalize()))
}

fn plain_file(path: &Path) -> Result<()> {
    ensure!(
        !platform::is_redirected(path)?,
        "Symbolic-link or redirected files are not supported: {}",
        path.display()
    );
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Not a regular file: {}",
        path.display()
    );
    Ok(())
}
pub(crate) fn read_only(path: &Path) -> Result<bool> {
    plain_file(path)?;
    Ok(fs::metadata(path)?.permissions().readonly())
}
fn writable_file(path: &Path) -> Result<()> {
    ensure!(!read_only(path)?, "File is read-only: {}", path.display());
    Ok(())
}

/// The .bak remains an opaque file. A zero-length file can never be a VAR,
/// even an empty ZIP. Do not accept it as a first backup or restore source.
fn require_backup_data(path: &Path) -> Result<()> {
    plain_file(path)?;
    ensure!(
        fs::metadata(path)?.len() > 0,
        "Empty backup cannot protect or restore the VAR: {}",
        path.display()
    );
    Ok(())
}
/// Only this directory belongs to the backup feature. Never probe other
/// subdirectories for an alternative backup, even if the selected one is gone.
fn checked_backup_dir(folder: &Path) -> Result<PathBuf> {
    let dir = folder.join(BACKUP_FOLDER_NAME);
    ensure!(
        !platform::is_redirected(&dir)?,
        "Redirected backup directories are not supported"
    );
    Ok(dir)
}
fn resolve_backup(folder: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
            && !name.contains([':', '/', '\\'])
            && name.to_ascii_lowercase().ends_with(".var"),
        "Invalid VAR filename for backup"
    );
    Ok(checked_backup_dir(folder)?.join(format!("{name}.bak")))
}
/// A quick existence check only; being present does not make a backup eligible for restore.
pub fn backup_exists(folder: &Path, name: &str) -> Result<bool> {
    exists(&resolve_backup(folder, name)?)
}
/// One pass over backup directory entries, without opening archives or targets.
pub fn backup_names(folder: &Path, stop: &AtomicBool) -> Result<HashSet<String>> {
    check_cancel(stop)?;
    let mut names = HashSet::new();
    let dir = checked_backup_dir(folder)?;
    check_cancel(stop)?;
    if exists(&dir)? {
        for entry in fs::read_dir(dir)? {
            check_cancel(stop)?;
            let filename = entry?.file_name();
            if let Some(name) = filename
                .to_str()
                .map(str::to_lowercase)
                .and_then(|n| n.strip_suffix(".var.bak").map(|p| format!("{p}.var")))
            {
                names.insert(name);
            }
        }
    }
    check_cancel(stop)?;
    Ok(names)
}
fn check_resolved_backup(folder: &Path, name: &str, expected: &Path) -> Result<()> {
    let resolved = resolve_backup(folder, name)?;
    ensure!(
        resolved == expected
            || (resolved.parent() == expected.parent()
                && resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_lowercase)
                    == expected
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_lowercase)
                && !platform::is_redirected(&resolved)?
                && !platform::is_redirected(expected)?
                && fs::canonicalize(&resolved)? == fs::canonicalize(expected)?),
        "Backup location changed during operation"
    );
    Ok(())
}
fn temp_path(folder: &Path, prefix: &str) -> Result<TempPath> {
    Ok(Builder::new()
        .prefix(prefix)
        .suffix(".tmp")
        .tempfile_in(folder)?
        .into_temp_path())
}
fn digest(path: &Path, stop: &AtomicBool) -> Result<String> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; CHUNK];
    let mut hash = Sha256::new();
    progress::begin("hash", file.metadata()?.len());
    loop {
        check_cancel(stop)?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        progress::advance(n as u64);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn same_replacement(actual: &Fingerprint, expected: &Fingerprint) -> bool {
    actual.device == expected.device
        && actual.inode == expected.inode
        && actual.size == expected.size
        && actual.modified_ns == expected.modified_ns
}
fn committed_fingerprint(
    path: &Path,
    replacement: &Fingerprint,
    operation: &str,
) -> Result<(Fingerprint, String)> {
    match checkpoint("identity_after_commit", path).and_then(|_| platform::fingerprint(path)) {
        Ok(actual) if same_replacement(&actual, replacement) => Ok((actual, String::new())),
        Ok(actual) => Ok((
            actual,
            format!(
                "{operation} replaced the file, but destination identity differs; refresh and check the VAR and any existing backup before retrying."
            ),
        )),
        Err(error) => Ok((
            replacement.clone(),
            format!(
                "{operation} replaced the file, but final destination identity could NOT be verified: {error:#}. Refresh and check the VAR and any existing backup before retrying."
            ),
        )),
    }
}

/// Non-mutating batch admission. Files are validated again under operation
/// guards; a successful probe is not a reservation on a Windows handle.
pub fn preflight_repack(path: &Path, expected: &Fingerprint) -> Result<()> {
    preflight_repack_access(path, expected).map(drop)
}

/// The returned presence is from the resolved backup path inspected in this
/// same pass. The UI cache must never be used to authorize a smaller budget.
pub(crate) fn preflight_repack_access(path: &Path, expected: &Fingerprint) -> Result<bool> {
    preflight_repack_access_with_options(path, expected, false)
}

/// Report actual backup presence, not whether the caller plans to create one.
/// An opt-out never requires a read handle on another file's contents.
pub(crate) fn preflight_repack_access_with_options(
    path: &Path,
    expected: &Fingerprint,
    skip_backup: bool,
) -> Result<bool> {
    writable_file(path)?;
    safety::check_target(path)?;
    ensure!(
        platform::fingerprint(path)? == *expected,
        "Source changed after selection"
    );
    planned_backup(path, skip_backup)
}

/// This step never requests write or replacement access to the selected VAR.
pub(crate) fn planned_backup(path: &Path, skip_backup: bool) -> Result<bool> {
    let folder = path.parent().context("Source has no parent folder")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid VAR filename")?;
    let backup = resolve_backup(folder, name)?;
    let existing = exists(&backup)?;
    if existing {
        plain_file(&backup)?;
        if !skip_backup {
            let _guard =
                platform::read_guard(&backup, false).context("Cannot open existing backup")?;
            require_backup_data(&backup)?;
        }
    }
    Ok(existing)
}

fn selected_backup<'a>(folder: &Path, selected: &'a BackupRecord) -> Result<&'a Fingerprint> {
    // Only compare path strings here. Deletion must not open, resolve or
    // otherwise require access to the VAR which may not even exist any more.
    ensure!(
        selected.target_path == folder.join(&selected.name),
        "Backup selection belongs to a different folder or VAR"
    );
    check_resolved_backup(folder, &selected.name, &selected.backup_path)?;
    let fp = selected
        .backup_fingerprint
        .as_ref()
        .context("Unknown backup identity")?;
    ensure!(
        fp.size == selected.size && fp.modified_ns == selected.modified_ns,
        "Inconsistent backup metadata; refresh the backup list"
    );
    plain_file(&selected.backup_path)?;
    Ok(fp)
}

fn restore_target(selected: &BackupRecord) -> Result<Option<Fingerprint>> {
    ensure!(
        selected.restorable(),
        "Invalid backup or unknown current VAR"
    );
    let path = &selected.target_path;
    let current = if exists(path)? {
        writable_file(path)?;
        safety::check_target(path)?;
        let fp = platform::fingerprint(path)?;
        platform::verify_replace_target(path, &fp)?;
        Some(fp)
    } else {
        None
    };
    ensure!(
        current == selected.target_fingerprint,
        "Restore target changed after selection; refresh and confirm again"
    );
    Ok(current)
}

fn pin_restore_source(selected: &BackupRecord) -> Result<platform::MoveGuard> {
    let folder = selected
        .target_path
        .parent()
        .context("Missing restore folder")?;
    let expected = selected_backup(&platform::normalized_path(folder)?, selected)?;
    let guard = platform::pin_move(&selected.backup_path, expected, folder)?;
    require_backup_data(&selected.backup_path)?;
    ensure!(
        platform::fingerprint(&selected.backup_path)? == *expected,
        "Backup changed after selection; refresh and confirm again"
    );
    Ok(guard)
}

pub fn preflight_restore(selected: &BackupRecord) -> Result<()> {
    let _guard = pin_restore_source(selected)?;
    restore_target(selected)?;
    Ok(())
}

fn pin_backup_for_deletion(
    folder: &Path,
    selected: &BackupRecord,
) -> Result<platform::BackupDeletion> {
    let folder = platform::normalized_path(folder)?;
    let fp = selected_backup(&folder, selected)?;
    platform::BackupDeletion::pin(&selected.backup_path, fp)
}

/// Acquire the same handle as the commit without setting a deletion flag.
pub fn preflight_delete_backup(folder: &Path, selected: &BackupRecord) -> Result<()> {
    pin_backup_for_deletion(folder, selected).map(drop)
}

pub fn delete_backup(folder: &Path, selected: &BackupRecord, stop: &AtomicBool) -> Result<()> {
    check_cancel(stop)?;
    progress::begin("delete_backup", 1);
    let pinned = pin_backup_for_deletion(folder, selected)?;
    let backup = &selected.backup_path;
    checkpoint("before_delete_backup", backup)?;
    check_resolved_backup(&platform::normalized_path(folder)?, &selected.name, backup)?;
    safety::check_vam()?;
    check_cancel(stop)?;
    pinned.commit()?;
    ensure!(
        !exists(backup)?,
        "Could not verify backup removal; refresh the backup list"
    );
    progress::advance(1);
    Ok(())
}

/// All paths, including the two-rename first backup, check the target again
/// immediately before the commit. An existing backup is pinned by the caller.
fn validate_commit(
    target: &Path,
    current: Option<&Fingerprint>,
    backup: &Path,
    require_existing_backup: bool,
    replace_readonly: bool,
    stop: &AtomicBool,
) -> Result<()> {
    check_cancel(stop)?;
    checkpoint("before_package_commit", target)?;
    check_cancel(stop)?;
    safety::check_vam()?;
    let folder = target.parent().context("Missing VAR folder")?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing VAR name")?;
    check_resolved_backup(folder, name, backup)?;
    if require_existing_backup {
        require_backup_data(backup)?;
    } else if exists(backup)? {
        plain_file(backup)?;
    }
    if let Some(expected) = current {
        if replace_readonly {
            platform::check_readonly_target(target, expected)?;
        } else {
            writable_file(target)?;
        }
        safety::check_target(target)?;
        platform::verify_replace_target(target, expected)
            .context("VAR changed before replacement")?;
    } else {
        ensure!(
            !exists(target)?,
            "A restore target appeared during the operation; it was not overwritten"
        );
    }
    check_cancel(stop)
}

/// A rename changes Windows ChangeTime. Compare identity, size and last write
/// time, then check that the name still identifies the single pinned file.
fn verify_moved_file(
    handle: &platform::MoveGuard,
    location: &Path,
    original: &Fingerprint,
) -> Result<()> {
    let moved = platform::fingerprint(location)?;
    ensure!(
        same_replacement(&moved, original),
        "Original file changed during move"
    );
    platform::verify_move_source(handle, &moved)
}

/// No rename here may overwrite anything, including a file created as we
/// release the original name. The journal is durable before either move.
pub(crate) fn move_first_backup(
    target: &Path,
    backup: &Path,
    before: &Fingerprint,
    temporary: &Path,
    output: &platform::Guard,
    replacement: &Fingerprint,
    stop: &AtomicBool,
) -> Result<()> {
    let folder = target.parent().context("Missing VAR folder")?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing VAR name")?;
    let backup_dir = backup.parent().context("Missing backup directory")?;
    let original = platform::pin_move(target, before, backup_dir)?;
    progress::begin("backup", 1);
    checkpoint("backup_move_pinned", target)?;
    check_cancel(stop)?;
    let mut transaction =
        crate::move_journal::begin(target, backup, before, replacement, temporary)?;
    let first = (|| -> Result<()> {
        check_resolved_backup(folder, name, backup)?;
        ensure!(!exists(backup)?, "First backup appeared before publication");
        safety::check_vam()?;
        platform::verify_move_source(&original, before)?;
        platform::verify_replace_target(temporary, replacement)?;
        check_cancel(stop)?;
        platform::publish_guarded(&original, backup, false)
            .context("Cannot move original to backup; existing backups are never overwritten")
    })();
    if let Err(error) = first {
        if platform::fingerprint(target).is_ok_and(|fp| fp == *before) {
            transaction.finish();
        }
        return Err(error);
    }

    // From here until publication or rollback, cancellation is deferred.
    let publish = (|| -> Result<()> {
        checkpoint("backup_moved", backup)?;
        verify_moved_file(&original, backup, before)?;
        check_resolved_backup(folder, name, backup)?;
        platform::verify_replace_target(temporary, replacement)?;
        platform::publish_guarded(output, target, false)
    })();
    if let Err(error) = publish {
        let rollback = (|| -> Result<()> {
            // Use the same handle, never reopen the backup or overwrite a newcomer.
            platform::publish_guarded(&original, target, false)?;
            verify_moved_file(&original, target, before)
        })();
        if let Err(rollback) = rollback {
            return Err(error).context(format!(
                "Backup move needs review: cannot confirm rollback ({rollback:#}). Check {} and {}; no existing file was overwritten.",
                target.display(), backup.display()
            ));
        }
        transaction.finish();
        return Err(error).context("Repack could not finish. The original VAR was moved back.");
    }
    #[cfg(test)]
    checkpoint("backup_output_published", target)?;
    transaction.finish();
    progress::advance(1);
    Ok(())
}

pub fn repack(
    path: &Path,
    expected: &Fingerprint,
    preserve_modified_time: bool,
    stop: &AtomicBool,
) -> Result<RepackResult> {
    repack_with_options(path, expected, preserve_modified_time, false, stop)
}

pub(crate) fn repack_with_options(
    path: &Path,
    expected: &Fingerprint,
    preserve_modified_time: bool,
    skip_backup: bool,
    stop: &AtomicBool,
) -> Result<RepackResult> {
    repack_configured(
        path,
        expected,
        preserve_modified_time,
        skip_backup,
        false,
        stop,
    )
}

pub(crate) fn repack_configured(
    path: &Path,
    expected: &Fingerprint,
    preserve_modified_time: bool,
    skip_backup: bool,
    clear_readonly: bool,
    stop: &AtomicBool,
) -> Result<RepackResult> {
    check_cancel(stop)?;
    let replace_readonly = read_only(path)?;
    ensure!(
        !replace_readonly || clear_readonly,
        "File is read-only: {}",
        path.display()
    );
    let path = platform::normalized_path(path)?;
    let _guard = platform::source_guard(&path)?;
    ensure!(
        read_only(&path)? == replace_readonly,
        "Source changed after selection"
    );
    let before = platform::fingerprint(&path)?;
    ensure!(
        before == *expected,
        "Source changed after selection; refresh and calculate again"
    );
    let package = read_package(&path, false, stop)?;
    let sizes = package.sizes;
    ensure!(
        platform::fingerprint(&path)? == before,
        "Source changed during inspection"
    );
    let name = path
        .file_name()
        .context("Missing source filename")?
        .to_string_lossy()
        .into_owned();
    ensure!(
        name.to_lowercase().ends_with(".var"),
        "Only VAR source files are supported"
    );
    if sizes.stored {
        return Ok(RepackResult {
            name,
            old_size: before.size,
            new_size: before.size,
            unpacked_size: sizes.payload,
            backup_created: false,
            skipped: true,
            fingerprint: before,
            verified: true,
            warning: String::new(),
        });
    }
    if replace_readonly {
        platform::check_readonly_target(&path, &before)?;
    }
    let folder = path.parent().context("Missing source directory")?;
    let backup = resolve_backup(folder, &name)?;
    let create_backup = !skip_backup && !exists(&backup)?;
    let existing_backup = if !skip_backup && !create_backup {
        let guard = platform::read_guard(&backup, false)?;
        require_backup_data(&backup)?;
        Some(guard)
    } else {
        None
    };
    let required = required_space(sizes.output);
    ensure!(
        platform::available_space(folder)? >= required,
        "Insufficient disk space: need {required} bytes for temporary files"
    );
    safety::check_target(&path)?;
    let mut temporary = temp_path(folder, ".varrecomp-output-")?;
    let output_hash = write_stored(package, &temporary, stop)?;
    checkpoint("repack_written", &temporary)?;
    if preserve_modified_time {
        platform::set_modified_ns(&temporary, before.modified_ns)?;
    }
    let output_guard = platform::guard_output(&temporary)?;
    let replacement = platform::fingerprint(&temporary)?;
    ensure!(
        !preserve_modified_time || replacement.modified_ns == before.modified_ns,
        "Could not preserve original modified date"
    );
    let verified = inspect_inner(&temporary, true, stop)?;
    ensure!(
        verified.stored
            && verified.payload == sizes.payload
            && replacement.size == sizes.output
            && digest(&temporary, stop)? == output_hash,
        "Output verification failed"
    );
    checkpoint("repack_output_sealed", &temporary)?;
    check_cancel(stop)?;
    ensure!(
        platform::fingerprint(&path)? == before,
        "Source changed during repack"
    );
    check_resolved_backup(folder, &name, &backup)?;
    if create_backup {
        let dir = backup.parent().context("Missing backup directory")?;
        match fs::create_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(e) => return Err(e.into()),
        }
        check_resolved_backup(folder, &name, &backup)?;
    }
    checkpoint("repack_flushed", &path)?;
    validate_commit(
        &path,
        Some(&before),
        &backup,
        existing_backup.is_some(),
        replace_readonly,
        stop,
    )?;
    if create_backup {
        move_first_backup(
            &path,
            &backup,
            &before,
            &temporary,
            &output_guard,
            &replacement,
            stop,
        )?;
    } else if replace_readonly {
        platform::publish_over_readonly(&output_guard, &path)?;
    } else {
        platform::publish_guarded(&output_guard, &path, true)?;
    }
    temporary.disable_cleanup(true);
    let (fingerprint, warning) = committed_fingerprint(&path, &replacement, "Repack")?;
    drop(output_guard);
    let verified = warning.is_empty();
    Ok(RepackResult {
        name,
        old_size: before.size,
        new_size: fingerprint.size,
        unpacked_size: sizes.payload,
        backup_created: create_backup,
        skipped: false,
        fingerprint,
        verified,
        warning,
    })
}

pub fn list_backups(folder: &Path) -> Result<Vec<BackupRecord>> {
    list_backups_cancellable(folder, &AtomicBool::new(false))
}

/// Cancels between filesystem calls; an OS-blocked read cannot be interrupted,
/// so callers also discard a cancelled request's response immediately.
pub fn list_backups_cancellable(folder: &Path, stop: &AtomicBool) -> Result<Vec<BackupRecord>> {
    check_cancel(stop)?;
    let folder = platform::normalized_path(folder)?;
    check_cancel(stop)?;
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    let backup_dir = checked_backup_dir(&folder)?;
    check_cancel(stop)?;
    if exists(&backup_dir)? {
        for entry in fs::read_dir(&backup_dir)? {
            check_cancel(stop)?;
            let entry_path = entry?.path();
            checkpoint("backup_list_entry", &entry_path)?;
            check_cancel(stop)?;
            let Some(backup_name) = entry_path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !backup_name.to_ascii_lowercase().ends_with(".var.bak") {
                continue;
            }
            let name = &backup_name[..backup_name.len() - 4];
            if !seen.insert(name.to_lowercase()) {
                continue;
            }
            let mut record = BackupRecord {
                name: name.to_owned(),
                backup_path: entry_path.clone(),
                target_path: folder.join(name),
                size: 0,
                modified_ns: 0,
                created_ns: None,
                target_fingerprint: None,
                current_unknown: false,
                backup_fingerprint: None,
            };
            // Keep invalid or conflicting entries visible, but never selectable.
            if let Ok(fp) = check_resolved_backup(&folder, name, &entry_path)
                .and_then(|_| plain_file(&entry_path))
                .and_then(|_| platform::fingerprint(&entry_path))
            {
                record.size = fp.size;
                record.modified_ns = fp.modified_ns;
                // A rename retains the original's creation date. Backup dates
                // come only from the app's local, file-identity-bound history.
                record.backup_fingerprint = Some(fp);
            }
            check_cancel(stop)?;
            // VAR information is for display and restore only. An access error
            // here must not invalidate an independently accessible backup.
            record.current_unknown = read_target_info(&mut record).is_err();
            records.push(record);
        }
    }
    check_cancel(stop)?;
    records.sort_by_key(|item| item.name.to_lowercase());
    Ok(records)
}

fn read_target_info(record: &mut BackupRecord) -> Result<()> {
    let path = &record.target_path;
    if !exists(path)? {
        return Ok(());
    }
    plain_file(path)?;
    let current = platform::normalized_path(path)?;
    let spelling = current
        .file_name()
        .and_then(|n| n.to_str())
        .context("Unsupported current VAR filename")?;
    ensure!(
        spelling.to_lowercase() == record.name.to_lowercase() && current.parent() == path.parent(),
        "Backup filename is not the current VAR name"
    );
    record.target_fingerprint = Some(platform::fingerprint(path)?);
    // Use actual spelling for a case-only rename on a Windows volume.
    record.name = spelling.to_owned();
    record.target_path = current;
    Ok(())
}

pub fn restore(selected: &BackupRecord, stop: &AtomicBool) -> Result<RestoreResult> {
    check_cancel(stop)?;
    progress::begin("restore", 1);
    let backup_guard = pin_restore_source(selected)?;
    let backup = &selected.backup_path;
    let was_readonly = read_only(backup)?;
    let backup_fp = selected
        .backup_fingerprint
        .as_ref()
        .context("Unknown backup identity")?;
    let target = &selected.target_path;
    ensure!(
        !platform::is_redirected(target)?,
        "Redirected restore files are not supported"
    );
    let _path_guard = platform::path_guard(target)?;
    let current = restore_target(selected)?;
    let _target_guard = if current.is_some() {
        Some(platform::read_guard(target, true)?)
    } else {
        None
    };
    checkpoint("restore_validated", backup)?;
    checkpoint("restore_output_sealed", backup)?;
    checkpoint("restore_before_publish", target)?;
    validate_commit(target, current.as_ref(), backup, true, false, stop)?;
    platform::verify_move_source(&backup_guard, backup_fp)?;
    check_cancel(stop)?;
    // A single protected rename consumes the backup and publishes the original
    // bytes and attributes. A missing target never permits replacement.
    platform::publish_guarded(&backup_guard, target, current.is_some())?;
    progress::advance(1);
    let (fingerprint, warning) = committed_fingerprint(target, backup_fp, "Restore")?;
    Ok(RestoreResult {
        name: selected.name.clone(),
        path: target.to_owned(),
        size: fingerprint.size,
        read_only: was_readonly,
        fingerprint,
        verified: warning.is_empty(),
        warning,
    })
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
