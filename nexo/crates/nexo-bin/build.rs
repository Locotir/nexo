//! Computes a build-time digest of the decompiler sources so cached output invalidates on rebuild
//! without embedding the decompiler source files in the binary.

const SOURCES: &[&str] = &[
    "src/decomp/ir.rs",
    "src/decomp/lift.rs",
    "src/decomp/lift/a64.rs",
    "src/decomp/lift/a64/emit.rs",
    "src/decomp/lift/a64/insn.rs",
    "src/decomp/lift/a64/raw.rs",
    "src/decomp/flow.rs",
    "src/decomp/divrec.rs",
    "src/decomp/structure.rs",
    "src/decomp/render.rs",
    "src/decomp/api.rs",
    "src/dwarf.rs",
];

fn main() {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    for path in SOURCES {
        println!("cargo:rerun-if-changed={path}");
        let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        for b in path.as_bytes().iter().chain(&[0u8]).chain(bytes.iter()) {
            hash ^= u128::from(*b);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    println!("cargo:rustc-env=NEXO_DECOMP_SRC_DIGEST={hash:032x}");
}
