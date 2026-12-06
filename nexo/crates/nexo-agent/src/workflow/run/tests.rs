use super::*;

#[test]
fn the_last_array_of_strings_is_the_list() {
    assert_eq!(parse_list("x\n[\"a\", \"b\"]").unwrap(), vec!["a", "b"]);
    // the last one wins, and text after it does not matter
    assert_eq!(parse_list("[\"a\"] then [\"b\", \"c\"] fin").unwrap(), vec!["b", "c"]);
    // an array of something else after it does not replace it
    assert_eq!(parse_list("[\"a\"]\nsizes [1, 2]").unwrap(), vec!["a"]);
    // an array inside a longer one is part of it
    assert!(parse_list("[[\"a\"], [\"b\"]]").unwrap_err().contains("not one of strings"));
    assert_eq!(parse_list("[]").unwrap(), Vec::<String>::new());
    assert!(parse_list("no list here").unwrap_err().contains("no JSON array"));
    assert!(parse_list("see [1, 2, 3]").unwrap_err().contains("not one of strings"));
    assert!(parse_list("broken [\"a\", ").unwrap_err().contains("no JSON array"));
}

fn words(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_count_line_needs_every_copy_to_begin_with_one_of_the_answers() {
    let yn = words(&["REAL", "NOT REAL"]);
    assert_eq!(count_line(&["REAL: a", "real. b", "NOT REAL"], &yn).as_deref(), Some("REAL 2 of 3, NOT REAL 1 of 3"));
    assert_eq!(count_line(&["Real", "**real**"], &yn).as_deref(), Some("REAL 2 of 2"));
    // an answer that is not in the list: no line
    assert_eq!(count_line(&["REAL", "Verdict: REAL"], &yn), None);
    assert_eq!(count_line(&["REAL", ""], &yn), None);
    // the first-word guess is gone: no `answers`, no line
    assert_eq!(count_line(&["Yes", "Yes"], &[]), None);
    assert_eq!(count_line(&["REAL"], &yn), None);
    // the longest entry wins when one begins with another
    assert_eq!(answer_of("not real at all", &words(&["NOT", "NOT REAL"])), Some(1));
    assert_eq!(answer_of("Not sure", &words(&["NOT", "NOT REAL"])), Some(0));
    assert_eq!(count_line(&["NOT REAL", "NOT REAL"], &words(&["NOT", "NOT REAL"])).as_deref(), Some("NOT REAL 2 of 2"));
}

#[test]
fn a_cut_says_how_much_and_keeps_whole_characters() {
    assert_eq!(cut("abc", 3), "abc");
    assert_eq!(cut("abcd", 3), "abc\n[cut: 1 more characters]");
    assert_eq!(cut("abcd", 0), "[cut: 4 more characters]");
    assert_eq!(cut("ééééé", 2), "éé\n[cut: 3 more characters]");
    assert_eq!(share(1), REPORT_CAP);
    assert_eq!(share(4), 6000);
    assert_eq!(share(5), 4800);
    assert_eq!(share(9), 2666);
}
