//! The reader's process: what the two sides say to each other, and either side.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, bail};
use futures::channel::oneshot;
use loft_docs::pdf::{PageImage, PageText, PdfDoc, PdfSession, Pin};
use loft_docs::pictures::MAX_SVG_BYTES;
use loft_docs::{Deck, DocKind, Document, WordDoc, Workbook};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Drawing, Opened, Pdf, Source, memory, svg};

/// The one argument a reader is started with.
const ARGUMENT: &str = "read-document";
/// The first a reader says.
const HELLO: &str = concat!("aere-reader ", env!("CARGO_PKG_VERSION"), " 1\n");
/// The longest answer taken. A document's pictures come to 256 MB at most, a page to 8192 × 8192 pixels.
const MAX_ANSWER: u32 = 400 * 1024 * 1024;
/// The longest description of slides, besides their pictures. What is short here is up to twenty times as long in memory.
const MAX_SLIDES: usize = 32 * 1024 * 1024;
/// The longest question: an SVG.
const MAX_QUESTION: u32 = MAX_SVG_BYTES as u32 + 1024;
const NOT_SHOWN: &str = "this can't be shown";
const TOO_MUCH_MEMORY: &str = "this needs too much memory to show";
/// Documents may nest deeply.
const STACK: usize = 16 * 1024 * 1024;

/// What one reader may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most memory it may hold, in bytes.
    pub memory: usize,
    /// How long opening may take.
    pub open: Duration,
    /// How long one page may take.
    pub page: Duration,
    /// How long one SVG may take.
    pub svg: Duration,
    /// How long a reader is kept for the next question.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 1536 * 1024 * 1024,
            open: Duration::from_secs(60),
            page: Duration::from_secs(30),
            svg: Duration::from_secs(10),
            idle: Duration::from_secs(20),
        }
    }
}

/// The first thing said to a reader. The document's bytes follow it.
#[derive(Serialize, Deserialize)]
struct Open {
    /// [`Limits::memory`].
    memory: usize,
    /// `None`: there is none, SVGs will come.
    document: Option<Kind>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kind {
    kind: DocKind,
    ext: String,
    length: u32,
}

/// What a reader that stays is asked.
#[derive(Serialize, Deserialize)]
enum Question {
    Text(usize),
    Draw(usize, f32),
    Marked(usize, u32, Vec<Pin>),
    Svg(serde_bytes::ByteBuf),
}

type Answer<T> = Result<T, String>;

#[derive(Serialize, Deserialize)]
enum Contents {
    Word(WordDoc),
    Spreadsheet(Workbook),
    Slides(Deck),
    Pdf {
        pages: Vec<(f32, f32)>,
        truncated: bool,
    },
    /// Ready for SVGs.
    Nothing,
}

fn send(to: &mut impl Write, what: &impl Serialize) -> io::Result<()> {
    let bytes = postcard::to_stdvec(what).map_err(io::Error::other)?;
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    to.write_all(&length.to_le_bytes())?;
    to.write_all(&bytes)?;
    to.flush()
}

fn receive<T: DeserializeOwned>(from: &mut impl Read, most: u32) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    if length > most {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    postcard::from_bytes(&exactly(from, length)?).map_err(io::Error::other)
}

/// The next `length` bytes, read incrementally in bounded chunks so an
/// untrusted length header never reserves memory before bytes actually arrive.
fn exactly(from: &mut impl Read, length: u32) -> io::Result<Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    let mut bytes = Vec::new();
    let mut buf = [0u8; CHUNK];
    let mut remaining = length as usize;
    while remaining > 0 {
        let want = remaining.min(CHUNK);
        let got = match from.read(&mut buf[..want]) {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            res => res?,
        };
        if got == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes
            .try_reserve(got)
            .map_err(|err| io::Error::new(io::ErrorKind::OutOfMemory, err))?;
        bytes.extend_from_slice(&buf[..got]);
        remaining -= got;
    }
    Ok(bytes)
}

// The reader's side.

/// Whether this program was started to read a document.
pub fn is_reader() -> bool {
    let mut arguments = std::env::args_os().skip(1);
    arguments.next().is_some_and(|first| first == ARGUMENT) && arguments.next().is_none()
}

/// Read the document that comes on standard input, answer on standard output, and end.
pub fn serve() -> ! {
    // Windows gives a program's first thread little stack.
    let done = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(read_and_answer)
        .and_then(|thread| {
            thread
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("panicked")))
        });
    std::process::exit(i32::from(done.is_err()));
}

fn read_and_answer() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    output.write_all(HELLO.as_bytes())?;
    output.flush()?;
    let open: Open = receive(&mut input, MAX_QUESTION)?;
    if !memory::limit(open.memory) {
        return send(
            &mut output,
            &Answer::<Contents>::Err("this program can't limit its memory".into()),
        );
    }
    let document = match open.document {
        None => None,
        Some(kind) => {
            if u64::from(kind.length) > loft_docs::MAX_FILE_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            if (kind.length as usize) > open.memory {
                std::process::exit(memory::TOO_MUCH);
            }
            let bytes = exactly(&mut input, kind.length)?;
            Some((kind, bytes))
        }
    };
    drop(input);
    // From here on something always listens: the app's end is this one's, however long the document takes.
    let (questions, asked) = mpsc::sync_channel(0);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(question) = receive::<Question>(&mut input, MAX_QUESTION) {
            if questions.send(question).is_err() {
                break;
            }
        }
        std::process::exit(0);
    });

    let mut pdf = None;
    let contents = match document {
        None => Ok(Contents::Nothing),
        Some((kind, bytes)) => match loft_docs::load_owned(kind.kind, &kind.ext, bytes) {
            Err(err) => Err(format!("{err:#}")),
            Ok(Document::Word(word)) => Ok(Contents::Word(word)),
            Ok(Document::Spreadsheet(book)) => Ok(Contents::Spreadsheet(book)),
            Ok(Document::Slides(deck)) => {
                let pictures: usize = deck.images.iter().map(|image| image.bytes.len()).sum();
                let size =
                    postcard::experimental::serialized_size(&deck).map_err(io::Error::other)?;
                match size - pictures {
                    ..=MAX_SLIDES => Ok(Contents::Slides(deck)),
                    _ => Err(TOO_MUCH_MEMORY.to_owned()),
                }
            }
            Ok(Document::Pdf(open)) => {
                let open = pdf.insert(open);
                Ok(Contents::Pdf {
                    pages: open.pages.clone(),
                    truncated: open.truncated,
                })
            }
        },
    };
    send(&mut output, &contents)?;
    drop(contents);
    memory::release_unused();
    let mut session = pdf.as_ref().map(PdfDoc::session);
    for question in asked {
        answer(session.as_mut(), question, &mut output)?;
        memory::release_unused();
    }
    Ok(())
}

fn answer(
    pdf: Option<&mut PdfSession<'_>>,
    question: Question,
    output: &mut impl Write,
) -> io::Result<()> {
    fn plain<T>(result: anyhow::Result<T>) -> Answer<T> {
        result.map_err(|err| format!("{err:#}"))
    }
    let pdf = || pdf.context("there is no PDF");
    match question {
        Question::Text(index) => send(output, &plain(pdf().and_then(|pdf| pdf.page_text(index)))),
        Question::Draw(index, scale) => send(
            output,
            &plain(pdf().and_then(|pdf| pdf.render(index, scale))),
        ),
        Question::Marked(index, width, pins) => {
            let png = pdf().and_then(|pdf| pdf.render_marked_png(index, width, &pins));
            send(output, &plain(png.map(serde_bytes::ByteBuf::from)))
        }
        Question::Svg(bytes) => send(output, &plain(svg::draw(&bytes))),
    }
}

// The app's side.

/// What is started to read a document.
#[derive(Debug, Clone)]
pub struct Program {
    path: PathBuf,
    /// The size and age of the file at `path` when this was made. An app that was updated while it runs would start another version of
    /// itself, whose words may mean something else.
    file: Option<(u64, SystemTime)>,
    pub limits: Limits,
}

static PROGRAM: OnceLock<Program> = OnceLock::new();
/// The one that draws SVGs for [`PROGRAM`].
static SVGS: OnceLock<Reader> = OnceLock::new();

/// From now on, start this program once more for every document.
pub fn read_in_own_process() -> io::Result<()> {
    // Linux: what runs, also when its file has been replaced by an update.
    #[cfg(target_os = "linux")]
    let path = PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let path = std::env::current_exe()?;
    let _ = PROGRAM.set(Program::new(path));
    Ok(())
}

pub(crate) fn program() -> Option<&'static Program> {
    PROGRAM.get()
}

fn file(path: &Path) -> Option<(u64, SystemTime)> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.len(), file.modified().ok()?))
}

impl Program {
    pub fn new(path: PathBuf) -> Self {
        Self {
            file: file(&path),
            path,
            limits: Limits::default(),
        }
    }

    /// See [`crate::open`].
    pub async fn open(&self, kind: DocKind, ext: &str, bytes: Vec<u8>) -> anyhow::Result<Opened> {
        if bytes.len() as u64 > loft_docs::MAX_FILE_BYTES {
            bail!(
                "the file is too large to preview ({:.1} MB; the limit is {} MB)",
                bytes.len() as f64 / (1024.0 * 1024.0),
                loft_docs::MAX_FILE_BYTES / (1024 * 1024)
            );
        }
        let document = Kind {
            kind,
            ext: ext.chars().take(16).collect(),
            length: u32::try_from(bytes.len())?,
        };
        let reader = Reader::new(self.clone(), Some((document, Arc::new(bytes))))?;
        Ok(match reader.contents().await? {
            Contents::Word(word) => Opened::Word(word),
            Contents::Spreadsheet(book) => Opened::Spreadsheet(book),
            Contents::Slides(deck) => Opened::Slides(deck),
            Contents::Pdf { pages, truncated } => Opened::Pdf(Pdf {
                pages,
                truncated,
                source: Source::Process(reader),
            }),
            Contents::Nothing => bail!(NOT_SHOWN),
        })
    }

    /// See [`crate::draw`].
    pub(crate) async fn draw(&self, svg: Vec<u8>) -> anyhow::Result<Drawing> {
        let reader = match SVGS.get() {
            Some(reader) => reader,
            None => {
                let new = Reader::new(self.clone(), None)?;
                SVGS.get_or_init(|| new)
            }
        };
        reader.draw(svg).await
    }

    /// A reader for SVGs.
    pub fn svgs(&self) -> anyhow::Result<Svgs> {
        Reader::new(self.clone(), None).map(Svgs)
    }
}

/// Draws one SVG after the other, in one process.
#[derive(Debug)]
pub struct Svgs(Reader);

impl Svgs {
    /// See [`crate::draw`].
    pub async fn draw(&self, svg: Vec<u8>) -> anyhow::Result<Drawing> {
        self.0.draw(svg).await
    }
}

/// One document's reader, or that of the SVGs. A thread of its own talks to the process and starts it again when it has ended.
#[derive(Debug)]
pub(crate) struct Reader {
    jobs: mpsc::Sender<Job>,
    process: Arc<Mutex<Process>>,
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;

/// The process, for whoever wants to end it.
#[derive(Debug, Default)]
struct Process {
    child: Option<Child>,
    /// Nobody needs one any more.
    over: bool,
}

impl Process {
    /// What it ended with, if it has.
    fn ended(&mut self) -> Option<ExitStatus> {
        self.child.as_mut()?.try_wait().ok()?
    }

    fn end(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn locked(process: &Mutex<Process>) -> MutexGuard<'_, Process> {
    process.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut process = locked(&self.process);
        process.over = true;
        process.end();
    }
}

impl Reader {
    fn new(program: Program, document: Option<(Kind, Arc<Vec<u8>>)>) -> anyhow::Result<Self> {
        let (jobs, todo) = mpsc::channel::<Job>();
        let process = Arc::<Mutex<Process>>::default();
        let mut worker = Worker {
            program,
            document,
            process: process.clone(),
            pipes: None,
        };
        std::thread::Builder::new()
            .name("reader".into())
            .spawn(move || {
                loop {
                    let job = match &worker.pipes {
                        None => todo.recv().ok(),
                        Some(_) => match todo.recv_timeout(worker.program.limits.idle) {
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                worker.end();
                                continue;
                            }
                            job => job.ok(),
                        },
                    };
                    let Some(job) = job else { break };
                    job(&mut worker);
                }
                worker.end();
            })?;
        Ok(Self { jobs, process })
    }

    /// Have the thread do something, unless nobody waits for it any more by then.
    async fn work<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Worker) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let (tell, told) = oneshot::channel();
        let job = Box::new(move |worker: &mut Worker| {
            if !tell.is_canceled() {
                let _ = tell.send(work(worker));
            }
        });
        self.jobs.send(job).ok().context(NOT_SHOWN)?;
        told.await.context(NOT_SHOWN)?
    }

    async fn contents(&self) -> anyhow::Result<Contents> {
        self.work(Worker::start).await
    }

    async fn ask<T: DeserializeOwned + Send + 'static>(
        &self,
        question: Question,
    ) -> anyhow::Result<T> {
        self.work(move |worker| worker.ask(question)).await
    }

    pub(crate) async fn page_text(&self, index: usize) -> anyhow::Result<PageText> {
        self.ask(Question::Text(index)).await
    }

    pub(crate) async fn render(&self, index: usize, scale: f32) -> anyhow::Result<PageImage> {
        self.ask(Question::Draw(index, scale)).await
    }

    pub(crate) async fn render_marked_png(
        &self,
        index: usize,
        width: u32,
        pins: &[Pin],
    ) -> anyhow::Result<Vec<u8>> {
        self.ask::<serde_bytes::ByteBuf>(Question::Marked(index, width, pins.to_vec()))
            .await
            .map(serde_bytes::ByteBuf::into_vec)
    }

    async fn draw(&self, svg: Vec<u8>) -> anyhow::Result<Drawing> {
        anyhow::ensure!(svg.len() <= MAX_SVG_BYTES, "the SVG is too large to show");
        self.ask(Question::Svg(svg.into())).await
    }
}

/// Why there is no answer.
enum Failed {
    /// It took too long.
    Late,
    /// It has ended.
    Gone,
}

/// The thread's side of a [`Reader`].
struct Worker {
    program: Program,
    document: Option<(Kind, Arc<Vec<u8>>)>,
    process: Arc<Mutex<Process>>,
    /// To a process that is ready for a question.
    pipes: Option<(ChildStdin, ChildStdout)>,
}

impl Worker {
    fn end(&mut self) {
        self.pipes = None;
        locked(&self.process).end();
    }

    /// Say something and wait for the answer, at most so long.
    fn exchange<T: Send + 'static>(
        &mut self,
        most: Duration,
        talk: impl FnOnce(&mut ChildStdin, &mut ChildStdout) -> io::Result<T> + Send + 'static,
    ) -> Result<T, Failed> {
        let (mut to, mut from) = self.pipes.take().ok_or(Failed::Gone)?;
        let (done, wait) = mpsc::sync_channel(1);
        // A pipe can't be waited for with a time limit. The thread ends with the process at the latest.
        std::thread::spawn(move || {
            let said = talk(&mut to, &mut from);
            let _ = done.send((said, to, from));
        });
        match wait.recv_timeout(most) {
            Ok((Ok(answer), to, from)) => {
                self.pipes = Some((to, from));
                Ok(answer)
            }
            Ok((Err(_), ..)) | Err(mpsc::RecvTimeoutError::Disconnected) => Err(Failed::Gone),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(Failed::Late),
        }
    }

    /// End it and say why, for the person.
    fn why(&mut self, failed: Failed) -> &'static str {
        let why = match failed {
            Failed::Late => "this takes too long to show",
            Failed::Gone => match self.ended() {
                Some(memory::TOO_MUCH) => TOO_MUCH_MEMORY,
                _ => NOT_SHOWN,
            },
        };
        self.end();
        why
    }

    /// What it ended with. Its pipes are closed, so it is ending, unless it is some other program.
    fn ended(&mut self) -> Option<i32> {
        for _ in 0..200 {
            if let Some(status) = locked(&self.process).ended() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    /// Start a process and have it open the document.
    fn start(&mut self) -> anyhow::Result<Contents> {
        self.end();
        if self.program.file != file(&self.program.path) {
            bail!("start the app again to see this: it was updated");
        }
        let mut command = Command::new(&self.program.path);
        command
            .arg(ARGUMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .context("the reader of documents can't be started")?;
        self.pipes = child.stdin.take().zip(child.stdout.take());
        {
            let mut process = locked(&self.process);
            process.child = Some(child);
            if process.over {
                process.end();
            }
        }

        let (kind, bytes) = self.document.clone().unzip();
        let open = Open {
            memory: self.program.limits.memory,
            document: kind,
        };
        let opened = self.exchange(self.program.limits.open, move |to, from| {
            let mut hello = [0; HELLO.len()];
            from.read_exact(&mut hello)?;
            if hello != HELLO.as_bytes() {
                return Ok(Err("another program answered".to_owned()));
            }
            send(to, &open)?;
            to.write_all(bytes.as_deref().map_or(&[][..], Vec::as_slice))?;
            to.flush()?;
            receive::<Answer<Contents>>(from, MAX_ANSWER)
        });
        match opened {
            Ok(Ok(contents)) => Ok(contents),
            Ok(Err(said)) => {
                self.end();
                bail!(said)
            }
            Err(failed) => bail!(self.why(failed)),
        }
    }

    fn ask<T: DeserializeOwned + Send + 'static>(
        &mut self,
        question: Question,
    ) -> anyhow::Result<T> {
        if self.pipes.is_none() || locked(&self.process).ended().is_some() {
            self.start()?;
        }
        let most = match question {
            Question::Svg(_) => self.program.limits.svg,
            _ => self.program.limits.page,
        };
        let answer = self.exchange(most, move |to, from| {
            send(to, &question)?;
            receive::<Answer<T>>(from, MAX_ANSWER)
        });
        match answer {
            Ok(answer) => answer.map_err(anyhow::Error::msg),
            Err(failed) => bail!(self.why(failed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn what_nobody_waits_for_is_not_worked_out() {
        let program = Program::new(std::env::current_exe().unwrap());
        let reader = Reader::new(program, None).unwrap();
        let mut context = Context::from_waker(Waker::noop());
        let (go, wait) = mpsc::channel::<()>();
        let mut first = std::pin::pin!(reader.work(move |_| Ok(wait.recv()?)));
        assert!(first.as_mut().poll(&mut context).is_pending());
        let ran = Arc::new(Mutex::new(false));
        let runs = ran.clone();
        {
            let given_up = std::pin::pin!(reader.work(move |_| {
                *runs.lock().unwrap() = true;
                Ok(())
            }));
            assert!(matches!(given_up.poll(&mut context), Poll::Pending));
        }
        let (done, last) = mpsc::channel();
        let mut after = std::pin::pin!(reader.work(move |_| Ok(done.send(())?)));
        assert!(after.as_mut().poll(&mut context).is_pending());
        go.send(()).unwrap();
        last.recv().unwrap();
        assert!(!*ran.lock().unwrap());
    }

    #[test]
    fn truncated_input_with_huge_length_fails_without_reserving() {
        let mut short = io::Cursor::new(b"short".as_slice());
        let err = exactly(&mut short, u32::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

        let mut header_only = io::Cursor::new(u32::MAX.to_le_bytes());
        let err = receive::<Vec<u8>>(&mut header_only, u32::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

        let mut exact = io::Cursor::new(b"hello world".as_slice());
        assert_eq!(exactly(&mut exact, 11).unwrap(), b"hello world");
    }
}
