// Changed for Aere Agents.
//! The app starts itself once more to read a document.

use aere_reader::{Opened, Program};
use loft_docs::DocKind;

#[test]
fn the_app_reads_documents_in_a_process_of_its_own() {
    let program = Program::new(env!("CARGO_BIN_EXE_aere-agents").into());
    let opened = program.open(DocKind::Spreadsheet, "csv", b"a,b".to_vec());
    let Opened::Spreadsheet(book) = futures::executor::block_on(opened).unwrap() else {
        panic!("not a spreadsheet");
    };
    assert_eq!(book.sheets[0].rows[0].len(), 2);
}
