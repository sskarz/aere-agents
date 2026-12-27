//! The reader, and an app that starts it, for this crate's tests.

use std::io::{Read as _, Write as _};
use std::time::Duration;

#[global_allocator]
static MEMORY: aere_reader::Memory = aere_reader::Memory;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if aere_reader::is_reader() {
        aere_reader::serve();
    }
    let mut svg = Vec::new();
    std::io::stdin().read_to_end(&mut svg)?;
    let _reader;
    if std::env::args().nth(1).as_deref() == Some("not idle") {
        let mut program = aere_reader::Program::new(std::env::current_exe()?);
        program.limits.idle = Duration::ZERO;
        let reader = program.svgs()?;
        futures::executor::block_on(reader.draw(svg))?;
        _reader = reader;
    } else {
        aere_reader::read_in_own_process()?;
        futures::executor::block_on(aere_reader::draw(svg))?;
    }
    std::io::stdout().write_all(b"drawn")?;
    std::io::stdout().flush()?;
    // Until its test ends it.
    std::thread::sleep(Duration::from_secs(600));
    Ok(())
}
