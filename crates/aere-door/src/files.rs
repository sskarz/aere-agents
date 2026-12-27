//! Files on their way from a device into a message.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use aere_secure::Now;
use aere_wire::{FilePart, FileState, Id, MAX_SENT_FILE_BYTES};
use loft_protocol::Attachment;

use crate::text::one_line;

pub(crate) const NOT_THERE: &str = "Its files didn\u{2019}t arrive. Send it again.";
const CANT_KEEP: &str = "That machine couldn\u{2019}t keep it. Its disk may be full.";
/// Of one device.
const MAX_FILES: usize = 40;
const MAX_BYTES: i64 = 600 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// Each lies under its own number, never under a name that somebody sent. After a restart they are gone: the device sends them again.
pub(crate) struct Files {
    folder: PathBuf,
    kept: HashMap<(String, Id), Kept>,
}

struct Kept {
    name: String,
    total: i64,
    have: i64,
    path: PathBuf,
    /// A part is on its way to the disk.
    is_busy: bool,
    since: Now,
}

/// Where a part goes.
struct Place {
    key: (String, Id),
    path: PathBuf,
}

/// Puts a part where it belongs, and says how much of the file is here. Writes to the disk. The part was looked at
/// ([`aere_wire::Request::is_within_limits`]).
pub(crate) fn take(files: &Mutex<Files>, device: &str, part: &FilePart, now: Now) -> FileState {
    let files = || files.lock().unwrap_or_else(PoisonError::into_inner);
    let place = match files().place(device, part, now) {
        Ok(place) => place,
        Err(state) => return state,
    };
    // Nobody waits for a slow disk meanwhile.
    let wrote = write(&place.path, part);
    files().wrote(&place, part, wrote.is_ok())
}

impl Files {
    /// `folder`: nobody else's, and only for this.
    pub fn new(folder: PathBuf) -> Self {
        // Left over from before. Not there is fine too.
        std::fs::remove_dir_all(&folder).ok();
        Self {
            folder,
            kept: HashMap::new(),
        }
    }

    /// `Err`: what the device hears at once.
    fn place(&mut self, device: &str, part: &FilePart, now: Now) -> Result<Place, FileState> {
        if part.total > MAX_SENT_FILE_BYTES as i64 {
            return Err(state(0, Some("It\u{2019}s too big to send.")));
        }
        let key = (device.to_owned(), part.file);
        if part.from == 0 && !self.kept.contains_key(&key) {
            let of_device = || self.kept.iter().filter(|((of, _), _)| of == device);
            let bytes: i64 = of_device().map(|(_, kept)| kept.total).sum();
            if of_device().count() >= MAX_FILES || bytes + part.total > MAX_BYTES {
                return Err(state(0, Some(CANT_KEEP)));
            }
            let kept = Kept {
                name: name(&part.name),
                total: part.total,
                have: 0,
                path: self.folder.join(Id::new().to_string()),
                is_busy: false,
                since: now,
            };
            self.kept.insert(key.clone(), kept);
        }
        let Some(kept) = self.kept.get_mut(&key) else {
            // It starts again from the beginning.
            return Err(state(0, None));
        };
        // Sent twice, or after a part that got lost: it hears how far this machine is.
        if kept.is_busy || part.from != kept.have || part.total != kept.total {
            return Err(state(kept.have, None));
        }
        kept.is_busy = true;
        let path = kept.path.clone();
        Ok(Place { key, path })
    }

    fn wrote(&mut self, place: &Place, part: &FilePart, is_there: bool) -> FileState {
        let kept = self.kept.get_mut(&place.key);
        let Some(kept) = kept.filter(|kept| kept.path == place.path) else {
            // Its device was removed meanwhile.
            std::fs::remove_file(&place.path).ok();
            return state(0, None);
        };
        if !is_there {
            self.remove(&place.key);
            return state(0, Some(CANT_KEEP));
        }
        kept.is_busy = false;
        kept.have += part.data.0.len() as i64;
        state(kept.have, None)
    }

    /// `None`: not all of them are here.
    pub fn attachments(&self, device: &str, ids: &[Id]) -> Option<Vec<Attachment>> {
        let one = |id: &Id| {
            let kept = self.kept.get(&(device.to_owned(), *id))?;
            (kept.have == kept.total).then(|| Attachment {
                name: kept.name.clone(),
                mime: mime(&kept.name).to_owned(),
                data: Default::default(),
                path: Some(kept.path.to_string_lossy().into_owned()),
            })
        };
        ids.iter().map(one).collect()
    }

    /// The engine has its own copies now.
    pub fn are_done(&mut self, device: &str, ids: &[Id]) {
        for id in ids {
            self.remove(&(device.to_owned(), *id));
        }
    }

    pub fn forget(&mut self, device: &str) {
        self.retain(|of, _| of != device);
    }

    /// When the oldest has been here long enough.
    pub fn deadline(&self) -> Option<Instant> {
        let ends = self.kept.values().map(|kept| kept.since.steady + LIFETIME);
        ends.min()
    }

    /// Those that no message came for.
    pub fn drop_old(&mut self, now: Now) {
        self.retain(|_, kept| now.steady < kept.since.steady + LIFETIME);
    }

    fn retain(&mut self, keeps: impl Fn(&str, &Kept) -> bool) {
        let gone: Vec<_> = self
            .kept
            .iter()
            .filter(|((device, _), kept)| !keeps(device, kept))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &gone {
            self.remove(key);
        }
    }

    fn remove(&mut self, key: &(String, Id)) {
        if let Some(kept) = self.kept.remove(key) {
            // It may never have got that far.
            std::fs::remove_file(kept.path).ok();
        }
    }
}

fn state(have: i64, problem: Option<&str>) -> FileState {
    let problem = problem.map(str::to_owned);
    FileState { have, problem }
}

fn write(path: &Path, part: &FilePart) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true);
    if part.from == 0 {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        options.create_new(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.seek(SeekFrom::Start(part.from as u64))?;
    file.write_all(&part.data.0)
}

/// Only a name: nothing in it leads into a folder.
fn name(sent: &str) -> String {
    let name = one_line(&sent.replace(['/', '\\', ':'], "-"), 120);
    match name.trim_start_matches('.') {
        "" => "file".into(),
        name => name.to_owned(),
    }
}

fn mime(name: &str) -> &'static str {
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_lowercase());
    match ending.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("pdf") => "application/pdf",
        Some("txt" | "md" | "csv" | "log") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Now {
        Now {
            steady: Instant::now(),
            unix: 1,
        }
    }

    fn part(file: Id, from: i64, total: i64, data: &[u8]) -> FilePart {
        FilePart {
            file,
            name: "../../.a/b.PNG".into(),
            total,
            from,
            data: data.to_vec().into(),
        }
    }

    #[test]
    fn a_file_comes_in_parts_and_goes_with_a_message() {
        let folder = tempfile::tempdir().expect("a folder");
        let files = Mutex::new(Files::new(folder.path().join("received")));
        let files = &files;
        let (id, now) = (Id::new(), now());
        assert_eq!(take(files, "me", &part(id, 0, 5, b"abc"), now).have, 3);
        assert_eq!(
            files.lock().expect("the files").attachments("me", &[id]),
            None,
            "not all of it"
        );
        assert_eq!(
            take(files, "me", &part(id, 0, 5, b"abc"), now).have,
            3,
            "sent twice"
        );
        assert_eq!(
            take(files, "me", &part(id, 4, 5, b"e"), now).have,
            3,
            "a gap"
        );
        assert_eq!(take(files, "me", &part(id, 3, 5, b"de"), now).have, 5);
        assert_eq!(
            files
                .lock()
                .expect("the files")
                .attachments("somebody else", &[id]),
            None
        );
        let there = files
            .lock()
            .expect("the files")
            .attachments("me", &[id])
            .expect("all of it");
        assert_eq!(
            (there[0].name.as_str(), there[0].mime.as_str()),
            ("-..-.a-b.PNG", "image/png")
        );
        let path = PathBuf::from(there[0].path.clone().expect("where it lies"));
        assert!(path.starts_with(folder.path().join("received")));
        assert_eq!(std::fs::read(&path).expect("its bytes"), b"abcde");
        files.lock().expect("the files").are_done("me", &[id]);
        assert_eq!(
            (
                files.lock().expect("the files").attachments("me", &[id]),
                path.exists()
            ),
            (None, false)
        );
    }

    #[test]
    fn a_device_keeps_only_so_much_here_and_only_for_a_day() {
        let folder = tempfile::tempdir().expect("a folder");
        let files = Mutex::new(Files::new(folder.path().join("received")));
        let files = &files;
        let start = now();
        for _ in 0..MAX_FILES {
            assert_eq!(
                take(files, "me", &part(Id::new(), 0, 2, b"a"), start).problem,
                None
            );
        }
        let one_more = part(Id::new(), 0, 2, b"a");
        assert!(take(files, "me", &one_more, start).problem.is_some());
        assert_eq!(take(files, "another", &one_more, start).problem, None);
        let later = Now {
            steady: start.steady + LIFETIME,
            unix: 1,
        };
        let start_of = |files: &Mutex<Files>| files.lock().expect("the files").deadline();
        assert_eq!(start_of(files), Some(later.steady));
        files.lock().expect("the files").drop_old(later);
        assert_eq!(take(files, "me", &one_more, later).problem, None);
        let on_disk = std::fs::read_dir(folder.path().join("received")).expect("the folder");
        assert_eq!(on_disk.count(), 1);

        let big = part(Id::new(), 0, MAX_SENT_FILE_BYTES as i64, b"a");
        for _ in 0..11 {
            let one = FilePart {
                file: Id::new(),
                ..big.clone()
            };
            assert_eq!(take(files, "me", &one, later).problem, None);
        }
        assert!(
            take(files, "me", &big, later).problem.is_some(),
            "too much together"
        );
        files.lock().expect("the files").forget("me");
        assert_eq!(take(files, "me", &big, later).problem, None);
    }
}
