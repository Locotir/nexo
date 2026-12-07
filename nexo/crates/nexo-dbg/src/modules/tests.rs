use super::loads;
use super::names::{demangled_eq, plain_name};

#[test]
fn a_mangled_rust_and_c_plus_plus_name_is_shown_demangled() {
    assert_eq!(nexo_bin::demangle("_ZN3foo3bar17h0123456789abcdefE"), "foo::bar");
    assert_eq!(nexo_bin::demangle("_ZN3Foo3barEv"), "Foo::bar()");
    // a name already shown is left as it is
    assert_eq!(nexo_bin::demangle("foo::bar"), "foo::bar");
}

#[test]
fn a_demangled_break_name_ignores_the_hash_and_the_argument_list() {
    assert!(demangled_eq("_ZN7mycrate5parse17h0123456789abcdefE", "mycrate::parse"));
    assert!(demangled_eq("mycrate::parse::h0123456789abcdef", "mycrate::parse"));
    assert!(demangled_eq("_ZN3Foo3barEv", "Foo::bar"));
    assert!(demangled_eq("Foo::bar(int, char)", "Foo::bar()"));
    assert!(!demangled_eq("_ZN3Foo3barEv", "Foo::baz"));
    assert!(!demangled_eq("mycrate::parse_all", "mycrate::parse"));
    assert!(!demangled_eq("anything", ""));
    assert_eq!(plain_name("Foo::bar(std::vector<int>) const"), "Foo::bar");
}
use crate::platform::Map;

fn piece(start: u64, end: u64, exec: bool, offset: u64, path: &str) -> Map {
    Map { start, end, read: true, write: false, exec, offset, path: path.into() }
}

#[test]
fn a_library_starts_at_its_load_and_not_at_a_copy_of_its_file_mapped_below_or_above_it() {
    let lib = "/x/libplugin.so";
    let maps = [
        // the program read the file into memory right below the load, and once more above it
        piece(0x7000, 0x9000, false, 0, lib),
        piece(0x9000, 0xa000, false, 0, lib),
        piece(0xa000, 0xb000, true, 0x1000, lib),
        piece(0xb000, 0xc000, false, 0x2000, lib),
        piece(0xc000, 0xd000, false, 0, ""),
        piece(0x20000, 0x22000, false, 0, lib),
    ];
    let l = loads(&maps);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].base, 0x9000);
}

#[test]
fn a_program_whose_code_is_its_first_piece_and_a_file_with_no_code_start_at_their_first_piece() {
    let maps = [
        // an old layout: code at offset 0, its data far above, at offset 0 again
        piece(0x400000, 0x401000, true, 0, "/x/old"),
        piece(0x600000, 0x601000, false, 0, "/x/old"),
        piece(0x7000_0000, 0x7000_1000, false, 0, "/x/data.bin"),
        piece(0x7000_1000, 0x7000_2000, false, 0x1000, "/x/data.bin"),
    ];
    let l = loads(&maps);
    let at: Vec<(&str, u64)> = l.iter().map(|m| (m.path.as_str(), m.base)).collect();
    assert_eq!(at, [("/x/old", 0x400000), ("/x/data.bin", 0x7000_0000)]);
}
