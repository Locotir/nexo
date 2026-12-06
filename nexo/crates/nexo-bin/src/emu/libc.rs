//! Library calls by name: the C string, memory, heap and output functions small programs use. A name with
//! no stub here returns `None` and the run stops on it, naming the import.

use super::mem::Fault;
use super::{Machine, Stop, FILE_BASE, MAX_LIB_BYTES};

mod heap;
mod numbers;
mod output;
mod strings;

use heap::{calloc, free, malloc, realloc};
use numbers::{abs, assert_fail, ctype_fn, ctype_loc, strtol};
use output::{fputs, fwrite, printf, putc, puts};
use strings::{bzero, memchr, memcmp, memcpy, memset, strcat, strchr, strcmp, strcpy, strdup, strlen, strncpy, strstr};

type Answer = Result<(u64, String, Option<String>), Stop>;

/// Where the character class tables for `__ctype_b_loc` and friends live (made on first use).
pub(super) const CTYPE_BASE: u64 = FILE_BASE + 0x10000;

/// Run the stub for `name`: the value for rax, the arguments as text and, when it reads better than hex,
/// the value as text. `None` when there is no stub.
pub(super) fn call(m: &mut Machine, name: &str) -> Option<Answer> {
    let name = name.strip_prefix("__imp_").unwrap_or(name);
    let r = match name {
        "strlen" | "strnlen" => strlen(m, name),
        "strcmp" | "strncmp" | "strcasecmp" | "strncasecmp" | "_stricmp" | "_strnicmp" | "strcoll" => strcmp(m, name),
        "memcmp" | "bcmp" => memcmp(m, name),
        "memcpy" | "memmove" | "mempcpy" | "__memcpy_chk" | "__memmove_chk" | "__mempcpy_chk" => memcpy(m, name),
        "memset" | "__memset_chk" => memset(m, name),
        "bzero" | "explicit_bzero" => bzero(m, name),
        "memchr" | "memrchr" => memchr(m, name),
        "strcpy" | "stpcpy" | "__strcpy_chk" | "__stpcpy_chk" => strcpy(m, name),
        "strncpy" | "__strncpy_chk" => strncpy(m, name),
        "strcat" | "strncat" | "__strcat_chk" | "__strncat_chk" => strcat(m, name),
        "strchr" | "strrchr" | "index" | "rindex" => strchr(m, name),
        "strstr" => strstr(m, name),
        "strdup" | "strndup" | "_strdup" => strdup(m, name),
        "malloc" => malloc(m, name),
        "calloc" => calloc(m, name),
        "realloc" => realloc(m, name),
        "free" => free(m, name),
        "puts" => puts(m, name),
        "putchar" | "putc" | "fputc" | "_IO_putc" | "putchar_unlocked" | "putc_unlocked" | "fputc_unlocked" => {
            putc(m, name)
        }
        "fputs" | "fputs_unlocked" => fputs(m, name),
        "fwrite" | "fwrite_unlocked" => fwrite(m, name),
        "fflush" | "setvbuf" | "setbuf" => Ok((0, String::new(), Some("0".into()))),
        "printf" | "fprintf" | "sprintf" | "snprintf" | "__printf_chk" | "__fprintf_chk" | "__sprintf_chk"
        | "__snprintf_chk" | "dprintf" => printf(m, name),
        "atoi" | "atol" | "atoll" | "strtol" | "strtoll" | "strtoul" | "strtoull" | "__isoc23_strtol"
        | "__isoc23_strtoul" | "__isoc23_strtoll" | "__isoc23_strtoull" => strtol(m, name),
        "abs" | "labs" | "llabs" => abs(m, name),
        "toupper" | "tolower" | "isdigit" | "isalpha" | "isalnum" | "isspace" | "isupper" | "islower" | "isxdigit"
        | "isprint" | "ispunct" | "iscntrl" | "isgraph" => ctype_fn(m, name),
        // macOS's <ctype.h> turns toupper and tolower into calls to these
        "__toupper" => ctype_fn(m, "toupper"),
        "__tolower" => ctype_fn(m, "tolower"),
        "__ctype_b_loc" | "__ctype_toupper_loc" | "__ctype_tolower_loc" => ctype_loc(m, name),
        "exit" | "_exit" | "_Exit" => a(m, 0, name).and_then(|c| Err(Stop::Exit(c as i32 as i64))),
        "abort" => Err(Stop::Abort("the program called abort()".into())),
        "__stack_chk_fail" | "__chk_fail" | "__fortify_fail" => Err(Stop::Abort(
            "stack smashing: the canary at fs:0x28 changed before the function returned (__stack_chk_fail)".into(),
        )),
        "__assert_fail" => assert_fail(m, name),
        _ => return None,
    };
    Some(r)
}

// ---- helpers ----

fn lib(call: &str, fault: Fault) -> Stop {
    Stop::LibFault { call: call.to_string(), fault }
}

fn a(m: &Machine, i: usize, call: &str) -> Result<u64, Stop> {
    m.arg(i).map_err(|f| lib(call, f))
}

fn cstr(m: &Machine, p: u64, max: usize, call: &str) -> Result<Vec<u8>, Stop> {
    m.mem.cstr(p, max).map(|(b, _)| b).map_err(|f| lib(call, f))
}

fn read(m: &Machine, p: u64, n: u64, call: &str) -> Result<Vec<u8>, Stop> {
    let n = big(n, call)?;
    let mut b = vec![0; n];
    m.mem.read(p, &mut b).map_err(|f| lib(call, f))?;
    Ok(b)
}

fn write(m: &mut Machine, p: u64, b: &[u8], call: &str) -> Result<(), Stop> {
    m.mem.write(p, b).map_err(|f| lib(call, f))
}

/// A length a stub will copy or compare, refused past a bound so one call cannot eat the machine.
fn big(n: u64, call: &str) -> Result<usize, Stop> {
    if n > MAX_LIB_BYTES {
        return Err(Stop::Abort(format!(
            "{call} was asked for {n:#x} bytes; nexo's stubs stop at {MAX_LIB_BYTES:#x} (a wrong length or a negative one?)"
        )));
    }
    Ok(n as usize)
}

const STR_MAX: usize = 1 << 20;

fn ok_num(v: u64, args: String) -> Answer {
    Ok((v, args, Some((v as i64).to_string())))
}

fn ok_ptr(m: &Machine, v: u64, args: String) -> Answer {
    Ok((v, args, Some(if v == 0 { "NULL".into() } else { m.show_ptr(v) })))
}
