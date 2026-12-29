//! Takes one plugin's folder out of a repository's `.tar.gz`, as GitHub makes them, or out of a `.zip` of its own, as Antigravity's
//! marketplace has them.
//!
//! The archive comes from the web, so nothing in it is trusted: only plain files, and links that stay inside the plugin, come out, under
//! names that can't lead elsewhere, up to a number of files and bytes ([`Files`]). The rest of the repository is read past.

use aere_kit::{File, Files, MAX_PLUGIN_BYTES, Refusal, parts, too_big};
use flate2::read::GzDecoder;
use std::io::{self, Read};
use tar::EntryType;

/// All that is read past on the way: a small archive can hold a huge one.
const MAX_STREAM: u64 = 2_000 * 1024 * 1024;
/// A long name, or what else is said about the next file.
const MAX_WORDS: u64 = 1024 * 1024;
const BROKEN: &str = "The download was incomplete. Try again.";

fn no<T>(why: &str) -> Result<T, Refusal> {
    Err(Refusal(why.into()))
}

fn broken<E>(_: E) -> Refusal {
    Refusal(BROKEN.into())
}

/// Counts what is read, and stops when it is too much or nobody waits for it any more.
struct Watched<'a, R> {
    from: R,
    left: u64,
    is_stopped: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if (self.is_stopped)() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let read = self.from.read(into)?;
        let Some(left) = self.left.checked_sub(read as u64) else {
            return Err(io::ErrorKind::FileTooLarge.into());
        };
        self.left = left;
        Ok(read)
    }
}

/// What is said about the next file before it.
#[derive(Default)]
struct Said {
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
}

/// The files in the folder `path` ("": all) of the repository in `archive`, and the commit it was made from, when it says.
pub fn untar(
    archive: impl Read,
    path: &str,
    is_stopped: &dyn Fn() -> bool,
) -> Result<(Files, Option<String>), Refusal> {
    let read_past = |err: io::Error| match err.kind() {
        io::ErrorKind::FileTooLarge => too_big::<()>().unwrap_err(),
        _ => broken(err),
    };
    let wanted = parts(path)?;
    let stream = Watched {
        from: GzDecoder::new(archive),
        left: MAX_STREAM,
        is_stopped,
    };
    let mut tar = tar::Archive::new(stream);
    let (mut files, mut commit, mut said) = (Files::default(), None, Said::default());
    let mut is_found = false;
    for entry in tar.entries().map_err(read_past)?.raw(true) {
        let mut entry = entry.map_err(read_past)?;
        let kind = entry.header().entry_type();
        let is_words = kind.is_pax_global_extensions()
            || kind.is_pax_local_extensions()
            || kind.is_gnu_longname()
            || kind.is_gnu_longlink();
        if is_words {
            if entry.size() > MAX_WORDS {
                return no(BROKEN);
            }
            let mut words = Vec::new();
            entry.read_to_end(&mut words).map_err(read_past)?;
            let until_end = |words: &[u8]| {
                let end = words.iter().position(|byte| *byte == 0);
                words[..end.unwrap_or(words.len())].to_vec()
            };
            if kind.is_gnu_longname() {
                said.path = Some(until_end(&words));
                continue;
            } else if kind.is_gnu_longlink() {
                said.link = Some(until_end(&words));
                continue;
            }
            for one in tar::PaxExtensions::new(&words) {
                let one = one.map_err(read_past)?;
                match (one.key_bytes(), kind.is_pax_global_extensions()) {
                    (b"comment", true) => {
                        commit = String::from_utf8(one.value_bytes().to_vec()).ok();
                    }
                    (b"path", false) => said.path = Some(one.value_bytes().to_vec()),
                    (b"linkpath", false) => said.link = Some(one.value_bytes().to_vec()),
                    // (Only for a file of 8 GB and more.)
                    (b"size", _) => return too_big(),
                    _ => {}
                }
            }
            continue;
        }
        let said = std::mem::take(&mut said);
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).ok();
        let name = match &said.path {
            Some(path) => text(path),
            None => text(&entry.path_bytes()),
        };
        // The first folder is the repository's own ("skills-4f1c…").
        let Some(name) = name else { continue };
        let Ok(names) = parts(&name) else { continue };
        let Some(inside) = names
            .get(1..)
            .and_then(|names| names.strip_prefix(&wanted[..]))
        else {
            continue;
        };
        if inside.is_empty() {
            // The plugin's own folder. (A file of that name isn't one.)
            is_found |= kind.is_dir();
            continue;
        }
        is_found = true;
        let inside = inside.join("/");
        match kind {
            EntryType::Regular | EntryType::Continuous => {
                if !Files::takes(&inside)? {
                    continue;
                }
                if !files.has_room(entry.size()) {
                    return too_big();
                }
                let runs = entry.header().mode().is_ok_and(|mode| mode & 0o100 != 0);
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).map_err(read_past)?;
                files.add(&inside, File { runs, bytes })?;
            }
            EntryType::Symlink => {
                let to = match &said.link {
                    Some(link) => text(link),
                    None => entry.link_name_bytes().and_then(|link| text(&link)),
                };
                if let Some(to) = to {
                    files.add_link(&inside, to)?;
                }
            }
            _ => {}
        }
    }
    // (What follows the end is empty; at its end gzip says whether it was whole.)
    io::copy(&mut tar.into_inner(), &mut io::sink()).map_err(read_past)?;
    if !is_found {
        return no("The plugin isn’t where its marketplace says it is.");
    }
    files.follow()?;
    Ok((files, commit))
}

/// The files in a plugin's own zip.
pub fn unzip(archive: &[u8]) -> Result<Files, Refusal> {
    const ODD: &str = "Its files are packed in a way Aere can’t open.";
    const KIND: u32 = 0o170_000;
    let mut zip = zip::ZipArchive::new(io::Cursor::new(archive)).map_err(broken)?;
    let mut files = Files::default();
    for ix in 0..zip.len() {
        let entry = zip.by_index(ix).map_err(|err| match err {
            zip::result::ZipError::UnsupportedArchive(_) => Refusal(ODD.into()),
            err => broken(err),
        })?;
        let name = entry.name().map_err(broken)?.into_owned();
        let mode = entry.unix_mode().unwrap_or(0);
        if entry.is_dir() || !Files::takes(&name)? {
            parts(&name)?;
            continue;
        }
        if !matches!(mode & KIND, 0 | 0o100_000) {
            return no(ODD);
        }
        let size = entry.size();
        if !files.has_room(size) {
            return too_big();
        }
        // (It may hold more than it says.)
        let mut bytes = Vec::new();
        let most = size.min(MAX_PLUGIN_BYTES) + 1;
        entry.take(most).read_to_end(&mut bytes).map_err(broken)?;
        if bytes.len() as u64 != size {
            return no(BROKEN);
        }
        let runs = mode & 0o100 != 0;
        files.add(&name, File { runs, bytes })?;
    }
    Ok(files)
}
