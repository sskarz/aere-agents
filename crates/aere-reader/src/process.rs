//! The reader's process: what the two sides say to each other, and either side.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::time::Duration;

use anyhow::{Context as _, bail};
use loft_docs::pdf::{PageImage, PageText, PdfDoc, Pin};
use loft_docs::{Deck, DocKind, Document, WordDoc, Workbook};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Opened, Pdf, Source, memory};

/// The one argument a reader is started with.
const ARGUMENT: &str = "read-document";
/// The first a reader says. An app that was updated while it runs starts another version of itself, whose words may mean something
/// else.
const HELLO: &str = concat!("aere-reader ", env!("CARGO_PKG_VERSION"), " 1\n");
/// The longest answer taken. A document's pictures come to 256 MB at most, a page to 8192 × 8192 pixels.
const MAX_ANSWER: u32 = 400 * 1024 * 1024;
/// The longest description of slides, besides their pictures. What is short here is up to twenty times as long in memory.
const MAX_SLIDES: usize = 32 * 1024 * 1024;
/// The longest question besides the document.
const MAX_QUESTION: u32 = 1024 * 1024;
const TOO_MUCH_MEMORY: &str = "this needs too much memory to show";
/// Documents may nest deeply.
const STACK: usize = 16 * 1024 * 1024;

/// What one reader may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The most memory it may hold, in bytes.
    pub memory: usize,
    /// How long opening may take.
    pub open: Duration,
    /// How long one page may take.
    pub page: Duration,
    /// How long the reader of a PDF waits for the next question before it ends.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 1536 * 1024 * 1024,
            open: Duration::from_secs(60),
            page: Duration::from_secs(30),
            idle: Duration::from_secs(20),
        }
    }
}

/// The first thing said to a reader. The document's bytes follow it.
#[derive(Serialize, Deserialize)]
struct Open {
    limits: Limits,
    kind: DocKind,
    ext: String,
    length: u32,
}

/// What a PDF's reader is asked next.
#[derive(Serialize, Deserialize)]
enum Question {
    Text(usize),
    Draw(usize, f32),
    Marked(usize, u32, Vec<Pin>),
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

/// The next `length` bytes. Makes room for them as they come.
fn exactly(from: &mut impl Read, length: u32) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(length.into()).read_to_end(&mut bytes)?;
    if bytes.len() != length as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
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
    let bytes = exactly(&mut input, open.length)?;
    drop(input);
    if !memory::limit(open.limits.memory) {
        return send(
            &mut output,
            &Answer::<Contents>::Err("this program can't limit its memory".into()),
        );
    }
    let document = loft_docs::load_bytes(open.kind, &open.ext, &bytes);
    drop(bytes);
    let pdf = match document {
        Err(err) => return send(&mut output, &Answer::<Contents>::Err(format!("{err:#}"))),
        Ok(Document::Word(word)) => return send(&mut output, &Answer::Ok(Contents::Word(word))),
        Ok(Document::Spreadsheet(book)) => {
            return send(&mut output, &Answer::Ok(Contents::Spreadsheet(book)));
        }
        Ok(Document::Slides(deck)) => {
            let pictures: usize = deck.images.iter().map(|image| image.bytes.len()).sum();
            let size = postcard::experimental::serialized_size(&deck).map_err(io::Error::other)?;
            let deck = match size - pictures {
                ..=MAX_SLIDES => Ok(Contents::Slides(deck)),
                _ => Err(TOO_MUCH_MEMORY.to_owned()),
            };
            return send(&mut output, &deck);
        }
        Ok(Document::Pdf(pdf)) => pdf,
    };
    let contents = Contents::Pdf {
        pages: pdf.pages.clone(),
        truncated: pdf.truncated,
    };
    send(&mut output, &Answer::Ok(contents))?;

    // A thread waits for questions, so that this one can stop waiting.
    let (questions, asked) = mpsc::sync_channel(0);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(question) = receive::<Question>(&mut input, MAX_QUESTION) {
            if questions.send(question).is_err() {
                break;
            }
        }
    });
    // A reader that was started again gets its question right after the document.
    let mut wait = open.limits.open;
    while let Ok(question) = asked.recv_timeout(wait) {
        answer(&pdf, question, &mut output)?;
        wait = open.limits.idle;
    }
    Ok(())
}

fn answer(pdf: &PdfDoc, question: Question, output: &mut impl Write) -> io::Result<()> {
    fn plain<T>(result: anyhow::Result<T>) -> Answer<T> {
        result.map_err(|err| format!("{err:#}"))
    }
    match question {
        Question::Text(index) => send(output, &plain(pdf.page_text(index))),
        Question::Draw(index, scale) => send(output, &plain(pdf.render(index, scale))),
        Question::Marked(index, width, pins) => {
            let png = pdf.render_marked_png(index, width, &pins);
            send(output, &plain(png.map(serde_bytes::ByteBuf::from)))
        }
    }
}

// The app's side.

/// What is started to read a document.
#[derive(Debug, Clone)]
pub struct Program {
    path: PathBuf,
    arguments: Vec<OsString>,
    pub limits: Limits,
}

static PROGRAM: OnceLock<Program> = OnceLock::new();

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

impl Program {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            arguments: vec![ARGUMENT.into()],
            limits: Limits::default(),
        }
    }

    /// See [`crate::open`].
    pub fn open(&self, kind: DocKind, ext: &str, bytes: Vec<u8>) -> anyhow::Result<Opened> {
        let reader = Reader {
            program: self.clone(),
            kind,
            ext: ext.chars().take(16).collect(),
            bytes: Arc::new(bytes),
            running: Mutex::new(None),
        };
        let (running, contents) = reader.start()?;
        Ok(match contents {
            Contents::Word(word) => Opened::Word(word),
            Contents::Spreadsheet(book) => Opened::Spreadsheet(book),
            Contents::Slides(deck) => Opened::Slides(deck),
            Contents::Pdf { pages, truncated } => {
                *reader
                    .running
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(running);
                Opened::Pdf(Pdf {
                    pages,
                    truncated,
                    source: Source::Process(Box::new(reader)),
                })
            }
        })
    }
}

/// One document's reader, started again when it has ended.
#[derive(Debug)]
pub(crate) struct Reader {
    program: Program,
    kind: DocKind,
    ext: String,
    bytes: Arc<Vec<u8>>,
    running: Mutex<Option<Running>>,
}

/// A process that is ended when nobody needs it.
#[derive(Debug)]
struct Running {
    child: Child,
    pipes: Option<(ChildStdin, ChildStdout)>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Why there is no answer.
enum Failed {
    /// It took too long, and was ended.
    Late,
    /// It has ended.
    Gone,
}

impl Running {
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
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                Err(Failed::Late)
            }
        }
    }

    /// Why it ended, for the person.
    fn why(mut self, failed: Failed) -> &'static str {
        match failed {
            Failed::Late => "this takes too long to show",
            Failed::Gone if self.ended() == Some(memory::TOO_MUCH) => TOO_MUCH_MEMORY,
            Failed::Gone => "this can't be shown",
        }
    }

    /// What it ended with. Its pipes are closed, so it is ending, unless it is some other program.
    fn ended(&mut self) -> Option<i32> {
        for _ in 0..200 {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }
}

impl Reader {
    /// Start a reader and have it open the document.
    fn start(&self) -> anyhow::Result<(Running, Contents)> {
        let mut command = Command::new(&self.program.path);
        command
            .args(&self.program.arguments)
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
        let pipes = child.stdin.take().zip(child.stdout.take());
        let mut running = Running { child, pipes };

        let open = Open {
            limits: self.program.limits,
            kind: self.kind,
            ext: self.ext.clone(),
            length: u32::try_from(self.bytes.len())?,
        };
        let bytes = self.bytes.clone();
        let opened = running.exchange(self.program.limits.open, move |to, from| {
            let mut hello = [0; HELLO.len()];
            from.read_exact(&mut hello)?;
            if hello != HELLO.as_bytes() {
                return Ok(None);
            }
            send(to, &open)?;
            to.write_all(&bytes)?;
            to.flush()?;
            receive::<Answer<Contents>>(from, MAX_ANSWER).map(Some)
        });
        match opened {
            Ok(Some(Ok(contents))) => Ok((running, contents)),
            Ok(Some(Err(said))) => bail!(said),
            Ok(None) => bail!("start the app again to see documents: it was updated"),
            Err(failed) => bail!(running.why(failed)),
        }
    }

    fn ask<T: DeserializeOwned + Send + 'static>(
        &self,
        question: impl Fn() -> Question,
    ) -> anyhow::Result<T> {
        let mut slot = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        // One that waited for long may just be ending: then a new one is asked.
        for waited in [true, false] {
            let mut running = match slot.take() {
                Some(running) if waited => running,
                _ if waited => continue,
                _ => self.start()?.0,
            };
            let question = question();
            let answer = running.exchange(self.program.limits.page, move |to, from| {
                send(to, &question)?;
                receive::<Answer<T>>(from, MAX_ANSWER)
            });
            match answer {
                Ok(answer) => {
                    *slot = Some(running);
                    return answer.map_err(anyhow::Error::msg);
                }
                Err(Failed::Gone) if waited => {}
                Err(failed) => bail!(running.why(failed)),
            }
        }
        bail!("this can't be shown")
    }

    pub(crate) fn page_text(&self, index: usize) -> anyhow::Result<PageText> {
        self.ask(|| Question::Text(index))
    }

    pub(crate) fn render(&self, index: usize, scale: f32) -> anyhow::Result<PageImage> {
        self.ask(|| Question::Draw(index, scale))
    }

    pub(crate) fn render_marked_png(
        &self,
        index: usize,
        width: u32,
        pins: &[Pin],
    ) -> anyhow::Result<Vec<u8>> {
        self.ask::<serde_bytes::ByteBuf>(|| Question::Marked(index, width, pins.to_vec()))
            .map(serde_bytes::ByteBuf::into_vec)
    }
}
