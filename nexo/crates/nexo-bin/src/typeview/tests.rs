use super::*;

#[test]
fn dims_split_off_the_end() {
    let ok = |t: &str| split_dims(t).ok().map(|(h, d)| (h.to_string(), d));
    assert_eq!(ok("u32[4]"), Some(("u32".into(), vec![Some(4)])));
    assert_eq!(ok("char *[2][0x3]"), Some(("char *".into(), vec![Some(2), Some(3)])));
    assert_eq!(ok("item[]"), Some(("item".into(), vec![None])));
    assert!(split_dims("u32[x]").is_err());
    assert!(split_dims("u32[0]").is_err());
}

#[test]
fn base_types_have_their_widths() {
    assert_eq!(base_ty("unsigned int", 8), Some(Ty::Int { w: 4, signed: false }));
    assert_eq!(base_ty("size_t", 4), Some(Ty::Int { w: 4, signed: false }));
    assert_eq!(base_ty("ptr", 4), Some(Ty::Ptr { w: 4, to: String::new() }));
    assert_eq!(base_ty("u128", 8), None);
}
