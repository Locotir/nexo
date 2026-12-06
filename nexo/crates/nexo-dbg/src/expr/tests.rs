use super::*;
use std::collections::HashMap;

#[derive(Default)]
struct T {
    vars: HashMap<String, Val>,
    calls: Vec<(u64, Vec<Arg>)>,
}
impl Env for T {
    fn reg(&mut self, n: &str) -> Option<u64> {
        match n.trim_start_matches('$') {
            "rax" => Some(7),
            "rdi" => Some(0x1000),
            "rbp" => Some(0x1100),
            _ => None,
        }
    }
    fn sym(&mut self, n: &str) -> Option<u64> {
        match n {
            "main" => Some(0x4000),
            "_ZN6LCRYPT7encryptEv.cold" => Some(0x4100),
            _ => None,
        }
    }
    fn load(&mut self, a: u64, size: usize) -> Option<u64> {
        let mask = u64::MAX >> (64 - 8 * size as u32);
        if (0x1000..0x1100).contains(&a) {
            Some((0xffff_ff00u64 + (a & 0xff)) & mask)
        } else if (0x2000..0x2100).contains(&a) {
            // a table of pointers: the pointer at 0x2000+k points at 0x1000+k
            Some((0x1000 + (a - 0x2000)) & mask)
        } else {
            None
        }
    }
    fn var(&mut self, n: &str) -> Option<Val> {
        self.vars.get(n).copied()
    }
    fn set_var(&mut self, n: &str, v: Val) -> bool {
        self.vars.insert(n.to_string(), v);
        true
    }
    fn call(&mut self, target: u64, args: &[Arg]) -> Result<u64> {
        self.calls.push((target, args.to_vec()));
        Ok(target + args.len() as u64)
    }
}

fn v(s: &str, e: &mut T) -> u64 {
    value(s, e).unwrap_or_else(|x| panic!("{s}: {x}"))
}

#[test]
fn operators_registers_names_and_memory() {
    let mut e = T::default();
    assert_eq!(v("rax == 7 && rax * 2 > 13", &mut e), 1);
    assert_eq!(v("main + 0x10", &mut e), 0x4010);
    assert_eq!(v("(rdi + 8) & 0xf", &mut e), 8);
    assert_eq!(v("*(u32*)(rdi+8)", &mut e), 0xffff_ff08);
    assert_eq!(v("*(u8*)(rdi+8)", &mut e), 8);
    assert_eq!(v("*(i32*)rdi < 0", &mut e), 1);
    assert_eq!(v("((u32*)rdi)[2]", &mut e), 0xffff_ff08);
    assert_eq!(v("-1 < 0", &mut e), 1);
    assert_eq!(v("1 << 4 | 3", &mut e), 0x13);
    assert!(value("rax +", &mut e).is_err());
    assert!(value("nope", &mut e).is_err());
    assert!(value("*0x5000", &mut e).unwrap_err().to_string().contains("cannot read"));
}

#[test]
fn a_deref_or_an_index_names_a_place_with_the_size_of_its_type() {
    let mut e = T::default();
    let p = |s: &str, e: &mut T| place(s, e).unwrap_or_else(|x| panic!("{s}: {x}"));
    assert_eq!(p("*(u32*)(rdi+8)", &mut e), Some(Place { addr: 0x1008, size: 4 }));
    assert_eq!(p("*(u8*)(rdi+8)", &mut e), Some(Place { addr: 0x1008, size: 1 }));
    assert_eq!(p("*(u64*)rdi", &mut e), Some(Place { addr: 0x1000, size: 8 }));
    // a plain number points at a word
    assert_eq!(p("*0x2000", &mut e), Some(Place { addr: 0x2000, size: 8 }));
    // what a `u32**` points at is a pointer
    assert_eq!(p("*(u32**)0x2004", &mut e), Some(Place { addr: 0x2004, size: 8 }));
    assert_eq!(p("((u32*)rdi)[2]", &mut e), Some(Place { addr: 0x1008, size: 4 }));
    assert_eq!(p("((u16*)rdi)[rax - 4]", &mut e), Some(Place { addr: 0x1006, size: 2 }));
    // other forms are not places here, and an operator's result has no address
    assert_eq!(p("rdi+8", &mut e), None);
    assert!(place("*(u32*)rdi + 1", &mut e).unwrap_err().to_string().contains("not one place"));
    assert!(place("((u32*)rdi)[1] + 1", &mut e).is_ok_and(|p| p.is_none()));
    assert!(place("nope[1]", &mut e).is_err());
}

#[test]
fn gdb_registers_and_void_pointers_read_like_gdb() {
    let mut e = T::default();
    assert_eq!(v("$rbp-0x100", &mut e), 0x1000);
    assert_eq!(v("(void*)($rbp-0x100)", &mut e), 0x1000);
    // a void* moves by bytes
    assert_eq!(v("(void*)($rbp-0x100) + 8", &mut e), 0x1008);
    // the table of pointers: *(void**)(0x2000+8) is 0x1008
    assert_eq!(v("*(void**)0x2008", &mut e), 0x1008);
    assert_eq!(v("*(u8*)*(void**)0x2008", &mut e), 8);
    assert_eq!(v("**(u8**)0x2008", &mut e), 8);
    assert_eq!(v("*(unsigned char*)*(void**)(0x2000 + 8)", &mut e), 8);
    assert_eq!(v("(char*)0x10 + 3", &mut e), 0x13);
    assert_eq!(v("$rax + 1", &mut e), 8);
}

#[test]
fn convenience_variables_keep_values_and_their_type() {
    let mut e = T::default();
    assert_eq!(v("$v = (void*)0x2000", &mut e), 0x2000);
    assert_eq!(v("$v + 8", &mut e), 0x2008);
    // `printf "%p", *(void**)($v+8)` shape
    assert_eq!(v("*(void**)($v+8)", &mut e), 0x1008);
    assert_eq!(v("$k = *(void**)($v + 0x10)", &mut e), 0x1010);
    assert_eq!(v("*(u8*)($k + 3)", &mut e), 0x13);
    assert_eq!(v("$n = 5", &mut e) + v("$n", &mut e), 10);
    let unset = value("$nothing + 1", &mut e).unwrap_err().to_string();
    assert!(unset.contains("$nothing") && unset.contains("set"), "{unset}");
    let reg = value("$rax = 3", &mut e).unwrap_err().to_string();
    assert!(reg.contains("register") && reg.contains("setreg"), "{reg}");
}

#[test]
fn casts_scale_pointers_and_cut_integers() {
    let mut e = T::default();
    assert_eq!(v("(unsigned char)0x1ff", &mut e), 0xff);
    assert_eq!(v("(int)0xffffffff < 0", &mut e), 1);
    assert_eq!(v("(unsigned int)0xffffffff > 0", &mut e), 1);
    assert_eq!(v("(unsigned long long)5 + 1", &mut e), 6);
    assert_eq!(v("(u32*)0x10 + 2", &mut e), 0x18);
    assert_eq!(v("(void**)0x10 + 2", &mut e), 0x20);
    assert_eq!(v("(u32*)0x18 - (u32*)0x10", &mut e), 2);
    assert_eq!(v("(u16*)0x20 - 3", &mut e), 0x1a);
    assert_eq!(v("sizeof(long) + sizeof(unsigned short)", &mut e), 10);
    assert_eq!(v("sizeof(char*)", &mut e), 8);
    assert_eq!(v("0x10UL + 1ull", &mut e), 0x11);
    // a parenthesis around a register or a name is not a cast
    assert_eq!(v("(rax) + (main)", &mut e), 0x4007);
    assert_eq!(v("*(const char*)0x1010", &mut e), 0x10);
}

#[test]
fn mangled_names_with_an_offset_are_one_name() {
    let mut e = T::default();
    assert_eq!(v("_ZN6LCRYPT7encryptEv.cold+0x59d", &mut e), 0x4100 + 0x59d);
    assert_eq!(v("(_ZN6LCRYPT7encryptEv.cold + 0x59d)", &mut e), 0x4100 + 0x59d);
}

#[test]
fn a_call_passes_numbers_and_text_and_gives_back_its_result() {
    let mut e = T::default();
    assert_eq!(v("main(1, rax + 1, \"a\\n\\x41\\0\")", &mut e), 0x4003);
    assert_eq!(e.calls, [(0x4000, vec![Arg::Num(1), Arg::Num(8), Arg::Text(b"a\nA\0".to_vec())])]);
    // the result takes part in the expression, a call through a pointer and an empty list included
    assert_eq!(v("main() + 1", &mut e), 0x4001);
    assert_eq!(v("(*(u64*)0x2008)(2)", &mut e), 0x1008 + 1);
    assert!(value("\"text\"", &mut e).unwrap_err().to_string().contains("argument of a call"));
    assert!(value("main(1 2)", &mut e).is_err());
    assert!(value("main(\"open", &mut e).unwrap_err().to_string().contains("closing"));
}

#[test]
fn has_call_tells_a_call_from_a_cast_or_sizeof() {
    for c in ["f(1)", "main(\"x\")", "(*p)(2)", "0x401000(3)", "(f)(1)", "t[1](2)", "x + g()", "\"s\""] {
        assert!(has_call(c), "{c}");
    }
    for c in ["(char*)(p)", "(unsigned long)(rax)", "sizeof(int)", "*(u32*)(rdi+8)", "rax + 8", "(rax) + (main)"] {
        assert!(!has_call(c), "{c}");
    }
}

#[test]
fn a_call_elsewhere_than_call_and_print_says_where_it_runs() {
    struct NoCalls;
    impl Env for NoCalls {
        fn reg(&mut self, _: &str) -> Option<u64> {
            None
        }
        fn sym(&mut self, _: &str) -> Option<u64> {
            Some(0x10)
        }
        fn load(&mut self, _: u64, _: usize) -> Option<u64> {
            None
        }
    }
    let e = value("f(1)", &mut NoCalls).unwrap_err().to_string();
    assert!(e.contains("`call <expr>` and `print <expr>`"), "{e}");
}

/// A 32-bit program stopped at `main`: its stack holds the return address, then `argv`, then other words.
struct Main32;
impl Env for Main32 {
    fn reg(&mut self, n: &str) -> Option<u64> {
        (n.trim_start_matches('$') == "esp").then_some(0x8000)
    }
    fn sym(&mut self, _: &str) -> Option<u64> {
        None
    }
    fn load(&mut self, a: u64, size: usize) -> Option<u64> {
        let words: [(u64, u32); 6] = [
            (0x8000, 0x1111_1111),
            (0x8004, 0x8010),
            (0x8008, 0xdead_beef),
            (0x8010, 0x8020),
            (0x8014, 0x8024),
            (0x8020, u32::from_le_bytes(*b"ab\0\0")),
        ];
        let mut mem = [0u8; 0x28];
        for (at, w) in words {
            let o = (at - 0x8000) as usize;
            mem[o..o + 4].copy_from_slice(&w.to_le_bytes());
        }
        let o = usize::try_from(a.checked_sub(0x8000)?).ok()?;
        let mut b = [0u8; 8];
        b[..size].copy_from_slice(mem.get(o..o + size)?);
        Some(u64::from_le_bytes(b))
    }
    fn ptr_bytes(&mut self) -> u8 {
        4
    }
}

#[test]
fn in_a_32_bit_program_pointers_and_long_are_4_bytes() {
    let v = |s: &str| value(s, &mut Main32).unwrap_or_else(|x| panic!("{s}: {x}"));
    // `argv` alone, not `argv` with the word after it in the high half
    assert_eq!(v("*(char**)($esp+4)"), 0x8010);
    assert_eq!(v("**(char***)($esp+4)"), 0x8020);
    assert_eq!(v("*(u8*)**(char***)($esp+4)"), u64::from(b'a'));
    // pointer arithmetic over pointers moves 4 bytes a step
    assert_eq!(v("((char**)0x8010)[1]"), 0x8024);
    assert_eq!(v("*((char**)0x8010 + 1)"), 0x8024);
    assert_eq!(v("(void**)0x10 + 2"), 0x18);
    assert_eq!(v("(char**)0x8014 - (char**)0x8010"), 1);
    // a word read through a plain number is a stack slot of the program
    assert_eq!(v("*$esp"), 0x1111_1111);
    assert_eq!(v("$esp[1]"), 0x8010);
    assert_eq!(v("sizeof(char*) + sizeof(long) + sizeof(size_t)"), 12);
    assert_eq!(v("sizeof(long long) + sizeof(u64)"), 16);
    assert_eq!(v("(long)0xffffffff < 0"), 1);
    assert_eq!(v("(char*)-1"), 0xffff_ffff);
}
