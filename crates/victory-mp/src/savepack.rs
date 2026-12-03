//! Save packs: a title's game saves as one `.zip`, to back them up or to
//! hand them to a friend (who then skips to where the pack was made).
//!
//! A pack holds `VICTORY-SAVE.txt` (a few `key=value` lines: `format`,
//! `title`, `made`, `note`) and the title's `saves` folder under `saves/`,
//! exactly as the save module keeps it (`<data>\<title>\saves\<user>\...`).
//! The game's graphics settings (`storage`) stay behind: they belong to the
//! PC they were made on. The Linux launcher writes and reads the same packs.
//!
//! Loading one first packs the saves it replaces into the backups folder,
//! then puts the new ones in place in one rename. A pack is checked before
//! anything is touched: only plain relative names under `saves/`, only
//! stored or deflated entries whose CRC matches, at most [`MAX_BYTES`].

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

pub const MANIFEST: &str = "VICTORY-SAVE.txt";
/// The title these saves are for when nothing else says.
pub const DEFAULT_TITLE: &str = "7952987A";
/// What one pack may hold, unpacked (the save module's quota is 256 MB).
pub const MAX_BYTES: u64 = 512 << 20;
const MAX_ENTRIES: usize = 20_000;

/// What a pack says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub title: String,
    pub made: String,
    pub note: String,
    /// Save files in it, and their size unpacked.
    pub files: usize,
    pub bytes: u64,
}

/// The title's saves under `data`: the one title folder with a `saves`
/// folder in it, else [`DEFAULT_TITLE`]'s (which may not exist yet).
pub fn saves_dir(data: &Path) -> (String, PathBuf) {
    let found: Vec<String> = std::fs::read_dir(data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("saves").is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    let title = match found.as_slice() {
        [one] => one.clone(),
        _ => DEFAULT_TITLE.to_owned(),
    };
    let dir = data.join(&title).join("saves");
    (title, dir)
}

/// Every file under `dir`, as `/`-separated paths relative to it, sorted.
fn files_under(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut todo = vec![(String::new(), dir.to_owned())];
    while let Some((rel, path)) = todo.pop() {
        for e in std::fs::read_dir(&path).with_context(|| format!("reading {}", path.display()))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let sub = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if e.file_type()?.is_dir() {
                todo.push((sub, e.path()));
            } else {
                out.push((sub, e.path()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Packs the saves in `saves` (of `title`) into `out`.
pub fn export(title: &str, saves: &Path, out: &Path, note: &str) -> Result<Info> {
    let (info, bytes) = pack_bytes(title, saves, note)?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = out.with_extension("zip.part");
    std::fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
        .with_context(|| format!("writing {}", out.display()))?;
    std::fs::rename(&tmp, out).with_context(|| format!("writing {}", out.display()))?;
    Ok(info)
}

/// The saves in `saves` (of `title`) as a pack, in memory.
pub fn pack_bytes(title: &str, saves: &Path, note: &str) -> Result<(Info, Vec<u8>)> {
    let files = files_under(saves).with_context(|| format!("no saves at {}", saves.display()))?;
    ensure!(
        !files.is_empty(),
        "there are no saves at {} yet",
        saves.display()
    );
    let made = now_text();
    let note = note.replace(['\r', '\n'], " ");
    let manifest =
        format!("format=1\ntitle={title}\nmade={made}\nnote={note}\nby=VIctory Together\n");
    let mut zip = ZipWriter::default();
    zip.add(MANIFEST, manifest.as_bytes());
    let mut bytes = 0;
    for (rel, path) in &files {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        bytes += data.len() as u64;
        zip.add(&format!("saves/{rel}"), &data);
    }
    let info = Info { title: title.to_owned(), made, note, files: files.len(), bytes };
    Ok((info, zip.finish()))
}

/// A pack's contents, checked: its manifest and its save files (relative to
/// `saves/`).
pub fn read(pack: &Path) -> Result<(Info, Vec<(String, Vec<u8>)>)> {
    let bytes = std::fs::read(pack).with_context(|| format!("reading {}", pack.display()))?;
    read_bytes(&bytes).with_context(|| format!("{} is not a save pack this can read", pack.display()))
}

/// [`read`] of a pack in memory.
pub fn read_bytes(bytes: &[u8]) -> Result<(Info, Vec<(String, Vec<u8>)>)> {
    let entries = unzip(bytes)?;
    let mut info = Info::default();
    let mut files = Vec::new();
    for (name, data) in entries {
        if name == MANIFEST {
            for line in String::from_utf8_lossy(&data).lines() {
                match line.split_once('=') {
                    Some(("format", v)) => ensure!(
                        v.trim() == "1",
                        "a save pack of a newer kind (format {v}); update the launcher"
                    ),
                    Some(("title", v)) => info.title = v.trim().to_owned(),
                    Some(("made", v)) => info.made = v.trim().to_owned(),
                    Some(("note", v)) => info.note = v.trim().to_owned(),
                    _ => {}
                }
            }
        } else if name.ends_with('/') {
            // A folder entry (from other zip tools): nothing to write.
        } else if let Some(rel) = name.strip_prefix("saves/") {
            ensure!(safe_path(rel), "the pack names a file it must not: {name}");
            info.bytes += data.len() as u64;
            files.push((rel.to_owned(), data));
        } else {
            bail!("the pack has a file outside saves/: {name}");
        }
    }
    ensure!(!files.is_empty(), "the pack has no saves in it");
    if info.title.is_empty() {
        info.title = DEFAULT_TITLE.to_owned();
    }
    ensure!(
        safe_part(&info.title),
        "the pack names a title it must not: {}",
        info.title
    );
    info.files = files.len();
    Ok((info, files))
}

/// A relative path of plain names: no `..`, no drive, no backslash.
fn safe_path(rel: &str) -> bool {
    !rel.is_empty() && rel.split('/').all(safe_part)
}

fn safe_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part.len() <= 255
        && part.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~' | b'%' | b'.' | b' ')
        })
}

/// What [`import`] did.
#[derive(Debug)]
pub struct Loaded {
    pub info: Info,
    /// Where the saves it replaced were packed (`None`: there were none).
    pub backup: Option<PathBuf>,
    /// The pack's user folder, put in this PC's one (`from`, `to`).
    pub moved_user: Option<(String, String)>,
}

/// Puts the saves of `pack` in place under `data`, after packing the ones
/// there into `backups`. The game must not be running.
pub fn import(pack: &Path, data: &Path, backups: &Path) -> Result<Loaded> {
    let (info, files) = read(pack)?;
    put_in_place(info, files, data, backups)
}

/// [`import`] of a pack in memory.
pub fn import_bytes(bytes: &[u8], data: &Path, backups: &Path) -> Result<Loaded> {
    let (info, files) = read_bytes(bytes)?;
    put_in_place(info, files, data, backups)
}

fn put_in_place(info: Info, mut files: Vec<(String, Vec<u8>)>, data: &Path, backups: &Path) -> Result<Loaded> {
    let title_dir = data.join(&info.title);
    let saves = title_dir.join("saves");
    // This PC's user folder, if it has exactly one and the pack another.
    let users = |names: &mut dyn Iterator<Item = String>| {
        let mut v: Vec<String> = names.collect();
        v.sort();
        v.dedup();
        v
    };
    let theirs = users(
        &mut files
            .iter()
            .filter_map(|(rel, _)| rel.split_once('/').map(|(u, _)| u.to_owned())),
    );
    let ours = users(
        &mut std::fs::read_dir(&saves)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_owned)),
    );
    let mut moved_user = None;
    if let ([from], [to]) = (theirs.as_slice(), ours.as_slice())
        && from != to
    {
        for (rel, _) in &mut files {
            if let Some(rest) = rel.strip_prefix(&format!("{from}/")) {
                *rel = format!("{to}/{rest}");
            }
        }
        moved_user = Some((from.clone(), to.clone()));
    }
    // The saves there now, packed first.
    let backup = if files_under(&saves).is_ok_and(|f| !f.is_empty()) {
        let at = backups.join(format!("{}-before-load-{}.zip", info.title, stamp()));
        export(
            &info.title,
            &saves,
            &at,
            "kept before a save pack was loaded",
        )?;
        Some(at)
    } else {
        None
    };
    // Written beside, then swapped in.
    let incoming = title_dir.join("saves.loading");
    let outgoing = title_dir.join("saves.replaced");
    let _ = std::fs::remove_dir_all(&incoming);
    let _ = std::fs::remove_dir_all(&outgoing);
    for (rel, bytes) in &files {
        let path = incoming.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    }
    if saves.exists() {
        std::fs::rename(&saves, &outgoing).with_context(|| {
            format!(
                "moving {} aside (is the game still running?)",
                saves.display()
            )
        })?;
    }
    if let Err(e) = std::fs::rename(&incoming, &saves) {
        // Put the old ones back.
        let _ = std::fs::rename(&outgoing, &saves);
        return Err(e).with_context(|| format!("putting the new saves at {}", saves.display()));
    }
    let _ = std::fs::remove_dir_all(&outgoing);
    Ok(Loaded {
        info,
        backup,
        moved_user,
    })
}

/// `YYYYMMDD-HHMMSS` (UTC), for file names.
pub fn stamp() -> String {
    let (y, mo, d, h, mi, s) = civil_now();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

fn now_text() -> String {
    let (y, mo, d, h, mi, s) = civil_now();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

fn civil_now() -> (i64, u32, u32, u32, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    civil(secs)
}

/// Seconds since 1970 as UTC date and time (Howard Hinnant's days-from-civil, inverted).
fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem / 60 % 60) as u32,
        (rem % 60) as u32,
    )
}

// ---- A small zip writer and reader (deflate through zlib-rs) ----

#[derive(Default)]
struct ZipWriter {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl ZipWriter {
    fn add(&mut self, name: &str, data: &[u8]) {
        let crc = zlib_rs::crc32::crc32(0, data);
        let packed = deflate(data);
        let (method, body): (u16, &[u8]) = match &packed {
            Some(p) if p.len() < data.len() => (8, p),
            _ => (0, data),
        };
        let (time, date): (u16, u16) = (0, (1 << 5) | 1 | ((2026 - 1980) << 9)); // 2026-01-01
        let offset = self.out.len() as u32;
        let head = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes()); // made by
            }
            h.extend(20u16.to_le_bytes()); // needed
            h.extend(0x0800u16.to_le_bytes()); // UTF-8 names
            h.extend(method.to_le_bytes());
            h.extend(time.to_le_bytes());
            h.extend(date.to_le_bytes());
            h.extend(crc.to_le_bytes());
            h.extend((body.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central {
                h.extend(0u16.to_le_bytes()); // comment
                h.extend(0u16.to_le_bytes()); // disk
                h.extend(0u16.to_le_bytes()); // internal attributes
                h.extend(0u32.to_le_bytes()); // external attributes
                h.extend(offset.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        self.out.extend(head(0x0403_4b50, false));
        self.out.extend(body);
        self.central.extend(head(0x0201_4b50, true));
        self.count += 1;
    }

    fn finish(mut self) -> Vec<u8> {
        let at = self.out.len() as u32;
        let size = self.central.len() as u32;
        self.out.extend(&self.central);
        self.out.extend(0x0605_4b50u32.to_le_bytes());
        self.out.extend([0u8; 4]);
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(size.to_le_bytes());
        self.out.extend(at.to_le_bytes());
        self.out.extend(0u16.to_le_bytes());
        self.out
    }
}

fn deflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; zlib_rs::compress_bound(data.len()) + 64];
    let config = zlib_rs::DeflateConfig {
        window_bits: -15,
        ..zlib_rs::DeflateConfig::new(6)
    };
    let (packed, rc) = zlib_rs::compress_slice(&mut buf, data, config);
    (rc == zlib_rs::ReturnCode::Ok).then(|| packed.to_vec())
}

fn inflate(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; size];
    let mut spare = [0u8; 1];
    let status = state
        .decompress(packed, &mut out, zlib_rs::InflateFlush::Finish)
        .ok()?;
    if status != zlib_rs::Status::StreamEnd {
        // All of it fitted but the end mark was not read yet.
        let rest = &packed[state.total_in() as usize..];
        let status = state
            .decompress(rest, &mut spare, zlib_rs::InflateFlush::Finish)
            .ok()?;
        if status != zlib_rs::Status::StreamEnd || state.total_out() as usize != size {
            return None;
        }
    }
    (state.total_out() as usize == size).then_some(out)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Every entry of a zip (stored or deflated; no zip64 or encryption).
fn unzip(b: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let tail = b.len().saturating_sub(22 + 0xffff);
    let end = (tail..b.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(b, i) == Some(0x0605_4b50))
        .context("no zip directory")?;
    let count = usize::from(u16_at(b, end + 10).context("short")?);
    ensure!(count <= MAX_ENTRIES, "too many files");
    let mut at = u32_at(b, end + 16).context("short")? as usize;
    let mut out = Vec::new();
    let mut total = 0u64;
    for _ in 0..count {
        ensure!(
            u32_at(b, at) == Some(0x0201_4b50),
            "a damaged zip directory"
        );
        let flags = u16_at(b, at + 8).context("short")?;
        let method = u16_at(b, at + 10).context("short")?;
        let crc = u32_at(b, at + 16).context("short")?;
        let packed = u32_at(b, at + 20).context("short")? as usize;
        let size = u32_at(b, at + 24).context("short")? as usize;
        let name_len = usize::from(u16_at(b, at + 28).context("short")?);
        let extra = usize::from(u16_at(b, at + 30).context("short")?);
        let comment = usize::from(u16_at(b, at + 32).context("short")?);
        let local = u32_at(b, at + 42).context("short")? as usize;
        let name = String::from_utf8(
            b.get(at + 46..at + 46 + name_len)
                .context("short")?
                .to_vec(),
        )
        .context("a file name that is not UTF-8")?;
        at += 46 + name_len + extra + comment;
        ensure!(flags & 1 == 0, "{name} is encrypted");
        ensure!(
            packed != 0xffff_ffff && size != 0xffff_ffff,
            "{name}: zip64 is not read"
        );
        total += size as u64;
        ensure!(
            total <= MAX_BYTES,
            "more than {} MB unpacked",
            MAX_BYTES >> 20
        );
        ensure!(
            u32_at(b, local) == Some(0x0403_4b50),
            "{name}: a damaged entry"
        );
        let start = local
            + 30
            + usize::from(u16_at(b, local + 26).context("short")?)
            + usize::from(u16_at(b, local + 28).context("short")?);
        let body = b.get(start..start + packed).context("short")?;
        let data = match method {
            0 => body.to_vec(),
            8 => inflate(body, size).with_context(|| format!("{name}: damaged"))?,
            m => bail!("{name}: packed a way this does not read ({m})"),
        };
        ensure!(
            data.len() == size && zlib_rs::crc32::crc32(0, &data) == crc,
            "{name}: its check does not match (damaged)"
        );
        out.push((name, data));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[(&str, &[u8])]) {
        for (rel, data) in files {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
        }
    }

    #[test]
    fn a_pack_round_trips_and_the_old_saves_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let big = vec![7u8; 100_000];
        tree(
            &a.join("7952987A/saves"),
            &[
                ("U1/scid/Player~1/v9/0", b"alpha"),
                ("U1/scid/Player~1/v9/manifest", &big),
            ],
        );
        tree(
            &b.join("7952987A/saves"),
            &[("U1/scid/Player~1/v2/0", b"old")],
        );
        let (title, saves) = saves_dir(&a);
        assert_eq!(title, "7952987A");
        let pack = tmp.path().join("p.zip");
        let info = export(&title, &saves, &pack, "after the bank").unwrap();
        assert_eq!((info.files, info.bytes), (2, 100_005));
        assert!(
            std::fs::metadata(&pack).unwrap().len() < 10_000,
            "compressed"
        );
        let loaded = import(&pack, &b, &tmp.path().join("backups")).unwrap();
        assert_eq!(loaded.info.note, "after the bank");
        let s = b.join("7952987A/saves/U1/scid/Player~1");
        assert_eq!(std::fs::read(s.join("v9/0")).unwrap(), b"alpha");
        assert!(!s.join("v2").exists(), "replaced, not merged");
        let (_, kept) = read(&loaded.backup.unwrap()).unwrap();
        assert_eq!(
            kept,
            vec![("U1/scid/Player~1/v2/0".to_owned(), b"old".to_vec())]
        );
        assert!(
            !b.join("7952987A/saves.loading").exists()
                && !b.join("7952987A/saves.replaced").exists()
        );
    }

    #[test]
    fn another_pcs_user_folder_is_put_in_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        tree(&a.join("7952987A/saves"), &[("THEIRS/x/0", b"1")]);
        tree(&b.join("7952987A/saves"), &[("OURS/x/0", b"2")]);
        let pack = tmp.path().join("p.zip");
        export("7952987A", &a.join("7952987A/saves"), &pack, "").unwrap();
        let loaded = import(&pack, &b, &tmp.path().join("k")).unwrap();
        assert_eq!(loaded.moved_user, Some(("THEIRS".into(), "OURS".into())));
        assert_eq!(
            std::fs::read(b.join("7952987A/saves/OURS/x/0")).unwrap(),
            b"1"
        );
    }

    #[test]
    fn a_pack_that_reaches_outside_is_refused_before_anything_is_touched() {
        let tmp = tempfile::tempdir().unwrap();
        for bad in [
            "saves/../../evil",
            "saves/U/..\\evil",
            "saves/C:/x",
            "other/x",
            "saves/a//b",
        ] {
            let mut z = ZipWriter::default();
            z.add(MANIFEST, b"format=1\ntitle=7952987A\n");
            z.add(bad, b"x");
            let p = tmp.path().join("bad.zip");
            std::fs::write(&p, z.finish()).unwrap();
            assert!(
                import(&p, &tmp.path().join("d"), &tmp.path().join("k")).is_err(),
                "{bad}"
            );
            assert!(!tmp.path().join("d").exists(), "{bad}: nothing written");
        }
        let mut z = ZipWriter::default();
        z.add(MANIFEST, b"format=1\ntitle=..\n");
        z.add("saves/U/0", b"x");
        let p = tmp.path().join("bad.zip");
        std::fs::write(&p, z.finish()).unwrap();
        assert!(read(&p).is_err());
    }

    #[test]
    fn damage_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let mut z = ZipWriter::default();
        z.add("saves/U/0", &[1u8; 5000]);
        let mut bytes = z.finish();
        bytes[60] ^= 0xff;
        let p = tmp.path().join("d.zip");
        std::fs::write(&p, &bytes).unwrap();
        assert!(read(&p).is_err());
    }

    #[test]
    fn dates_are_right() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(1_796_256_000 + 3661), (2026, 12, 3, 1, 1, 1));
    }
}
