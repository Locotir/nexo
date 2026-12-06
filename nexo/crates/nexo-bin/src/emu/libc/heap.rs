//! The heap: malloc, calloc, realloc and free over the machine's blocks.

use super::super::{Block, Machine, Stop, MAX_LIB_BYTES};
use super::{a, ok_ptr, read, write, Answer};

pub(super) fn malloc(m: &mut Machine, call: &str) -> Answer {
    let n = a(m, 0, call)?;
    let p = if n > MAX_LIB_BYTES { None } else { m.alloc(n) };
    ok_ptr(m, p.unwrap_or(0), n.to_string())
}

pub(super) fn calloc(m: &mut Machine, call: &str) -> Answer {
    let (k, n) = (a(m, 0, call)?, a(m, 1, call)?);
    let p = match k.checked_mul(n) {
        Some(t) if t <= MAX_LIB_BYTES => m.alloc(t),
        _ => None,
    };
    ok_ptr(m, p.unwrap_or(0), format!("{k}, {n}"))
}

/// The live block that starts at `p`, or the reason `p` cannot be freed or resized.
fn block(m: &Machine, p: u64, call: &str) -> Result<Block, Stop> {
    match m.blocks.get(&p) {
        Some(b) if b.freed => Err(Stop::Abort(format!(
            "{call}({p:#x}): heap block #{} was already freed (double free or use after free)",
            b.n
        ))),
        Some(b) => Ok(b.clone()),
        None => Err(Stop::Abort(format!("{call}({p:#x}): not a pointer malloc returned ({})", m.place(p)))),
    }
}

pub(super) fn free(m: &mut Machine, call: &str) -> Answer {
    let p = a(m, 0, call)?;
    if p != 0 {
        block(m, p, call)?;
        if let Some(b) = m.blocks.get_mut(&p) {
            b.freed = true;
        }
    }
    Ok((0, format!("{p:#x}"), Some(String::new())))
}

pub(super) fn realloc(m: &mut Machine, call: &str) -> Answer {
    let (p, n) = (a(m, 0, call)?, a(m, 1, call)?);
    if p == 0 {
        return malloc(m, call);
    }
    let old = block(m, p, call)?;
    let Some(d) = (n <= MAX_LIB_BYTES).then(|| m.alloc(n)).flatten() else {
        return ok_ptr(m, 0, format!("{p:#x}, {n}"));
    };
    let b = read(m, p, old.size.min(n), call)?;
    write(m, d, &b, call)?;
    if let Some(b) = m.blocks.get_mut(&p) {
        b.freed = true;
    }
    ok_ptr(m, d, format!("{p:#x}, {n}"))
}
