//! A reader and nothing else, for the tests.

#[global_allocator]
static MEMORY: aere_reader::Memory = aere_reader::Memory;

fn main() {
    if aere_reader::is_reader() {
        aere_reader::serve();
    }
}
